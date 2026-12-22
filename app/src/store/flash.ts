// The firmware file to flash, the options, and the flash in progress. Kept outside the Flash
// view so that "Flash again" in the top bar, F8, and flashing when the file changes work
// from every view.
//
// The debug server opens the image by path, and a browser never says where a picked file
// lives, so the app sends the file's bytes to the app server (`POST /files`) and passes the
// path it answers to flash.program. A path typed by the person goes to the server as is.

import { create } from "zustand";
import type { AfterFlash, ConfirmationRequest, FlashOutcomeReply, JobInfoReply, JobState, MethodName, Methods } from "../api/generated";
import { RpcError, appToken } from "../api/rpc";
import { canRead, firmwareKind } from "../lib/files";
import { kv } from "../lib/kv";
import { api, refreshStatus, sleep, useApp } from "./app";

/** Where the image comes from. */
export type Source =
  /** A file picked or dropped where the browser gives a handle: read again on every flash. */
  | { kind: "handle"; id: string; name: string; handle: FileSystemFileHandle }
  /** A file from a plain file input: a snapshot taken when it was picked. */
  | { kind: "file"; id: string; name: string; file: File }
  /** A path that the debug server opens itself. */
  | { kind: "path"; id: string; name: string; path: string };

/** What the app last saw of a picked file on disk. */
export interface FileFacts {
  size: number;
  lastModified: number;
}

/** A finished flash or erase job's result, as the server reports it. */
export interface FlashResult {
  /** What an erase erased: "all", or a range such as "0x08004000..0x08008000". */
  erased?: string;
  bytes?: number;
  sectors_erased?: number;
  sectors_skipped?: number;
  verified?: boolean | null;
  duration_ms?: number;
  then?: string;
}

export interface FlashRun {
  action: "flash" | "erase";
  /** The file flashed, or the chip for an erase. */
  name: string;
  state: JobState;
  /** What is happening now, such as "uploading", "erasing" or "programming". */
  stage: string;
  fraction: number;
  message?: string;
  job?: string;
  /** Why this flash started. */
  trigger: "person" | "file changed";
  startedAt: number;
  finishedAt?: number;
  result?: FlashResult;
  error?: string;
  hint?: string;
}

/** A file flashed before, which the person can pick again. */
export interface Recent {
  id: string;
  name: string;
  kind: "handle" | "path";
  path?: string;
  flashedAt: number;
  outcome: string;
}

interface FlashStore {
  source?: Source;
  facts?: FileFacts;
  /** The file's modification time when it was picked or last flashed, to tell a new build. */
  baseModified?: number;
  then: AfterFlash;
  verify: boolean;
  /** Flash again whenever the picked file changes on disk. */
  watch: boolean;
  /** Where a raw binary goes, as typed, such as "0x08000000". Empty means the start of flash. */
  baseAddress: string;
  run?: FlashRun;
  recents: Recent[];
  set(patch: Partial<Pick<FlashStore, "then" | "verify" | "watch" | "baseAddress">>): void;
}

const RECENTS_KEY = "dseg-flash-recent";
const OPTIONS_KEY = "dseg-flash-options";
const MAX_RECENTS = 6;

function loadJson<T>(key: string, fallback: T): T {
  try {
    const text = localStorage.getItem(key);
    return text ? { ...fallback, ...JSON.parse(text) } : fallback;
  } catch {
    return fallback;
  }
}

const savedOptions = loadJson(OPTIONS_KEY, { then: "run" as AfterFlash, verify: true, watch: false, baseAddress: "" });

export const useFlash = create<FlashStore>((set, get) => ({
  then: savedOptions.then,
  verify: savedOptions.verify,
  watch: savedOptions.watch,
  baseAddress: savedOptions.baseAddress,
  recents: (() => {
    try {
      return JSON.parse(localStorage.getItem(RECENTS_KEY) ?? "[]") as Recent[];
    } catch {
      return [];
    }
  })(),
  set(patch) {
    set(patch);
    const { then, verify, watch, baseAddress } = get();
    localStorage.setItem(OPTIONS_KEY, JSON.stringify({ then, verify, watch, baseAddress }));
  },
}));

export function isFlashing(): boolean {
  return useFlash.getState().run?.state === "running";
}

function newId(): string {
  return crypto.randomUUID();
}

/** Makes `source` the file to flash. */
export async function choose(source: Source) {
  let facts: FileFacts | undefined;
  if (source.kind === "file") facts = { size: source.file.size, lastModified: source.file.lastModified };
  if (source.kind === "handle") {
    // A handle already among the recent files keeps its id, so the list holds it once.
    for (const r of useFlash.getState().recents) {
      if (r.kind !== "handle") continue;
      const known = await kv.get<FileSystemFileHandle>(`handle:${r.id}`).catch(() => undefined);
      if (known && (await known.isSameEntry(source.handle).catch(() => false))) {
        source = { ...source, id: r.id };
        break;
      }
    }
    try {
      const file = await source.handle.getFile();
      facts = { size: file.size, lastModified: file.lastModified };
    } catch {
      // Not readable until the person allows it; the first flash asks.
    }
  }
  useFlash.setState({ source, facts, baseModified: facts?.lastModified });
  localStorage.setItem("dseg-flash-current", source.id);
  if (source.kind === "handle") void kv.set(`handle:${source.id}`, source.handle).catch(() => {});
  if (source.kind === "path") localStorage.setItem("dseg-image", source.path);
}

export function chooseHandle(handle: FileSystemFileHandle) {
  return choose({ kind: "handle", id: newId(), name: handle.name, handle });
}

export function chooseFile(file: File) {
  return choose({ kind: "file", id: newId(), name: file.name, file });
}

export function choosePath(path: string) {
  const name = path.split(/[\\/]/).pop() || path;
  const known = useFlash.getState().recents.find((r) => r.kind === "path" && r.path === path);
  return choose({ kind: "path", id: known?.id ?? newId(), name, path });
}

/** Picks a recent file again. Undefined when it is no longer available. */
export async function chooseRecent(recent: Recent): Promise<boolean> {
  if (recent.kind === "path" && recent.path) {
    await choose({ kind: "path", id: recent.id, name: recent.name, path: recent.path });
    return true;
  }
  const handle = await kv.get<FileSystemFileHandle>(`handle:${recent.id}`).catch(() => undefined);
  if (!handle) return false;
  await choose({ kind: "handle", id: recent.id, name: recent.name, handle });
  return true;
}

export function forgetRecent(id: string) {
  const recents = useFlash.getState().recents.filter((r) => r.id !== id);
  useFlash.setState({ recents });
  localStorage.setItem(RECENTS_KEY, JSON.stringify(recents));
  void kv.delete(`handle:${id}`).catch(() => {});
}

export function clearSource() {
  useFlash.setState({ source: undefined, facts: undefined, baseModified: undefined });
  localStorage.removeItem("dseg-flash-current");
}

/** Picks the file flashed last, as the app starts. */
async function restore() {
  const id = localStorage.getItem("dseg-flash-current");
  const recent = useFlash.getState().recents.find((r) => r.id === id);
  if (recent) await chooseRecent(recent).catch(() => false);
}

class Stop extends Error {}

function update(patch: Partial<FlashRun>) {
  const run = useFlash.getState().run;
  if (run) useFlash.setState({ run: { ...run, ...patch } });
}

/** Sends a file to the app server and answers the path the debug server can open. */
async function upload(file: File): Promise<string> {
  const response = await fetch(`/files?name=${encodeURIComponent(file.name)}`, {
    method: "POST",
    headers: { "x-dseg-token": appToken(), "content-type": "application/octet-stream" },
    body: file,
  });
  if (!response.ok) {
    const text = await response.text().catch(() => "");
    throw new Error(text || `The app server refused the file (HTTP ${response.status}).`);
  }
  const answer = (await response.json()) as { path: string };
  return answer.path;
}

/** The path to flash `source` from, sending the file's current bytes first if needed. */
async function imagePath(source: Source, ask: boolean): Promise<string> {
  if (source.kind === "path") return source.path;
  let file: File;
  if (source.kind === "handle") {
    if (!(await canRead(source.handle, ask))) {
      throw new Stop(`The app may not read ${source.name}. Choose the file again, or allow access when asked.`);
    }
    file = await source.handle.getFile();
    useFlash.setState({ facts: { size: file.size, lastModified: file.lastModified } });
  } else {
    file = source.file;
  }
  update({ stage: "sending the file", message: `${Math.round(file.size / 1024)} KB` });
  try {
    const path = await upload(file);
    useFlash.setState({ baseModified: file.lastModified });
    return path;
  } catch (e) {
    if (e instanceof DOMException && e.name === "NotReadableError") {
      throw new Stop(`${source.name} changed on disk since it was picked. Choose it again to flash the new build.`);
    }
    throw e;
  }
}

/** The start of the chip's first flash region, as the chip describes it. */
export function flashStart(): string | undefined {
  const region = useApp.getState().chip?.memory.find((m) => m.kind === "flash");
  return region === undefined ? undefined : String(region.start);
}

type FlashMethod = Extract<MethodName, "flash.program" | "flash.erase">;

/**
 * Calls flash.program or flash.erase. When the work touches memory the chip guards, such as
 * option bytes, the server asks a person first: the confirmation dialog shows the request,
 * and the call is repeated with the person's answer.
 */
async function program<M extends FlashMethod>(method: M, params: Methods[M]["params"]): Promise<FlashOutcomeReply> {
  try {
    return await api(method, params, { quiet: true });
  } catch (e) {
    if (!(e instanceof RpcError) || e.kind !== "confirmation_required") throw e;
    const request = e.details as ConfirmationRequest;
    update({ stage: "waiting for your confirmation", message: undefined });
    const deadline = Date.now() + request.expires_in_s * 1000;
    while (Date.now() < deadline) {
      await sleep(400);
      const { pending } = await api("confirm.list", {}, { quiet: true });
      if (!pending.some((p) => p.confirmation === request.confirmation)) break;
    }
    const confirmed = { ...params, _meta: { confirmation: request.confirmation } } as Methods[M]["params"];
    return api(method, confirmed, { quiet: true });
  }
}

function describe(result: FlashResult | undefined): string {
  if (!result) return "flashed";
  const parts = [result.verified === true ? "verified" : result.verified === false ? "verify failed" : "flashed"];
  if (result.duration_ms !== undefined) parts.push(`${(result.duration_ms / 1000).toFixed(1)} s`);
  return parts.join(" · ");
}

function remember(source: Source, outcome: string) {
  if (source.kind === "file") return;
  const entry: Recent = {
    id: source.id,
    name: source.name,
    kind: source.kind,
    path: source.kind === "path" ? source.path : undefined,
    flashedAt: Date.now(),
    outcome,
  };
  const recents = [entry, ...useFlash.getState().recents.filter((r) => r.id !== source.id)].slice(0, MAX_RECENTS);
  useFlash.setState({ recents });
  localStorage.setItem(RECENTS_KEY, JSON.stringify(recents));
}

/** Follows a flash or erase job until it ends, showing its progress. */
async function follow(job: string): Promise<JobInfoReply> {
  update({ job });
  while (true) {
    const info = await api("job.status", { job }, { quiet: true });
    update({
      state: info.job_state,
      stage: info.progress?.stage ?? (info.job_state === "running" ? "starting" : ""),
      fraction: info.job_state === "done" ? 1 : (info.progress?.fraction ?? 0),
      message: info.progress?.message ?? undefined,
    });
    if (info.job_state !== "running") return info;
    await sleep(200);
  }
}

/** Records how a job ended. */
function finish(info: JobInfoReply): FlashResult | undefined {
  const result = info.result as FlashResult | undefined;
  update({
    finishedAt: Date.now(),
    result,
    error: info.job_state === "failed" ? (info.error?.message ?? "The job failed.") : undefined,
    hint: info.error?.hint ?? undefined,
  });
  return result;
}

function failed(e: unknown) {
  const message = e instanceof Error ? e.message : String(e);
  update({
    state: "failed",
    finishedAt: Date.now(),
    error: message,
    hint: e instanceof RpcError ? (e.hint ?? undefined) : undefined,
  });
  return message;
}

/** Flashes the chosen file into the current session's target. */
export async function flash(trigger: FlashRun["trigger"] = "person") {
  const { source, then, verify, baseAddress } = useFlash.getState();
  if (!source || isFlashing()) return;
  const app = useApp.getState();
  if (!app.session) {
    app.toast({ tone: "error", title: "No target to flash", body: "Open a session on a probe first." });
    return;
  }
  useFlash.setState({
    run: { action: "flash", name: source.name, state: "running", stage: "starting", fraction: 0, trigger, startedAt: Date.now() },
  });
  try {
    const image = await imagePath(source, trigger === "person");
    update({ stage: "starting", message: undefined });
    const raw = firmwareKind(source.name) === "bin";
    const base = raw ? baseAddress.trim() || flashStart() : undefined;
    const r = await program("flash.program", { image, then, verify, wait_ms: 0, base_address: base ?? null });
    const info = await follow(r.job);
    const result = finish(info);
    if (info.job_state === "done") {
      remember(source, describe(result));
      if (trigger !== "person" || useApp.getState().view !== "flash") {
        useApp.getState().toast({
          tone: result?.verified === false ? "error" : "success",
          title: `Flashed ${source.name}${trigger === "file changed" ? " (changed on disk)" : ""}`,
          body: result?.then ? `Target ${result.then}.` : undefined,
        });
      }
    }
  } catch (e) {
    const message = failed(e);
    if (useApp.getState().view !== "flash") {
      useApp.getState().toast({ tone: "error", title: `Could not flash ${source.name}`, body: message });
    }
  } finally {
    void refreshStatus();
  }
}

/** Erases all of the chip's main flash, leaving the core halted. */
export async function eraseChip() {
  if (isFlashing() || !useApp.getState().session) return;
  const chip = useApp.getState().chip?.name ?? useApp.getState().status?.chip?.name ?? "the chip";
  useFlash.setState({
    run: { action: "erase", name: chip, state: "running", stage: "erasing", fraction: 0, trigger: "person", startedAt: Date.now() },
  });
  try {
    const r = await program("flash.erase", { all: true, wait_ms: 0 });
    finish(await follow(r.job));
  } catch (e) {
    failed(e);
  } finally {
    void refreshStatus();
  }
}

/** Stops the flash in progress. Flash may be left partly programmed. */
export async function cancelFlash() {
  const job = useFlash.getState().run?.job;
  if (job) await api("job.cancel", { job }).catch(() => {});
}

/** Loads the chosen file's symbols without flashing, for a target that already runs it. */
export async function loadSymbols() {
  const { source } = useFlash.getState();
  if (!source || !useApp.getState().session) return;
  try {
    const path = await imagePath(source, true);
    const r = await api("session.load_image", { path });
    useApp.getState().toast({ tone: "success", title: r.summary });
    await refreshStatus();
  } catch (e) {
    if (!(e instanceof RpcError)) {
      useApp.getState().toast({ tone: "error", title: e instanceof Error ? e.message : String(e) });
    }
  }
}

/** How often a picked file is checked for a new build. */
const WATCH_MS = 1000;

let pendingModified: number | undefined;

/**
 * Notices a picked file changing on disk, to show it and, with `watch` on, flash the new
 * build. A change is acted on once the file has stopped changing for one check, so a
 * linker still writing it is not caught halfway.
 */
async function check() {
  const { source, facts, watch, baseModified } = useFlash.getState();
  if (source?.kind !== "handle") return;
  if (!(await canRead(source.handle, false))) return;
  let file: File;
  try {
    file = await source.handle.getFile();
  } catch {
    return;
  }
  const now = { size: file.size, lastModified: file.lastModified };
  if (useFlash.getState().source !== source) return;
  if (baseModified === undefined) {
    useFlash.setState({ facts: now, baseModified: now.lastModified });
    return;
  }
  if (now.size !== facts?.size || now.lastModified !== facts?.lastModified) {
    useFlash.setState({ facts: now });
    pendingModified = now.lastModified;
    return;
  }
  const changed = now.lastModified !== baseModified;
  if (watch && changed && pendingModified === now.lastModified && !isFlashing() && useApp.getState().session) {
    pendingModified = undefined;
    void flash("file changed");
  }
}

function startWatching() {
  setInterval(() => void check(), WATCH_MS);
  document.addEventListener("visibilitychange", () => void check());
}

void restore();
startWatching();
