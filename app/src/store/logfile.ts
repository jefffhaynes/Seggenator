// Writes the console's lines to a file on the person's disk as they arrive, like the
// terminal logging of SEGGER's RTT Viewer. Lines are taken as the buffer receives them, so
// logging goes on while the window is hidden, whatever the console's search or channel
// filter shows.
//
// The File System Access API writes to a temporary copy that replaces the file only when
// it is closed. To keep what has been logged on disk, the file is closed and opened again
// every few seconds. Opening it again copies the file so far, so the interval grows with the
// time that takes.

import { create } from "zustand";
import { channelNames } from "../lib/format";
import { useApp } from "./app";
import { buffer, formatRow } from "./rtt";

interface LogFile {
  /** The file's name while logging. */
  name?: string;
  /** Lines written since logging started. */
  lines: number;
  error?: string;
}

export const useLogFile = create<LogFile>(() => ({ lines: 0 }));

let handle: FileSystemFileHandle | undefined;
let writer: FileSystemWritableFileStream | undefined;
let pending: string[] = [];
let stopListening: (() => void) | undefined;
let timer: ReturnType<typeof setInterval> | undefined;
let lastCommit = 0;
let commitEvery = 5_000;
let queue: Promise<void> = Promise.resolve();

function stamp() {
  return new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-");
}

/** Asks where to log, then writes every new line there until `stopLogging`. */
export async function startLogging(): Promise<void> {
  if (handle) return;
  let picked: FileSystemFileHandle;
  try {
    picked = await window.showSaveFilePicker!({
      id: "dseg-rtt-log",
      suggestedName: `rtt-${stamp()}.log`,
      types: [{ description: "Log file", accept: { "text/plain": [".log", ".txt"] } }],
    });
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") return;
    throw e;
  }
  handle = picked;
  writer = await picked.createWritable();
  lastCommit = performance.now();
  commitEvery = 5_000;
  pending = [];
  useLogFile.setState({ name: picked.name, lines: 0, error: undefined });
  stopListening = buffer.onPush((rows) => {
    const names = channelNames(useApp.getState().status?.rtt?.up_channels);
    for (const r of rows) pending.push(formatRow(r, names));
  });
  timer = setInterval(() => void flush(false), 500);
  window.addEventListener("pagehide", onPageHide);
}

function onPageHide() {
  void stopLogging();
}

/** Writes what has arrived; with `last`, closes the file for good. */
function flush(last: boolean): Promise<void> {
  queue = queue.then(async () => {
    if (!writer || !handle) return;
    try {
      if (pending.length) {
        const lines = pending;
        pending = [];
        await writer.write(lines.join("\n") + "\n");
        useLogFile.setState((s) => ({ lines: s.lines + lines.length }));
      }
      if (last) {
        await writer.close();
        writer = undefined;
        return;
      }
      if (performance.now() - lastCommit >= commitEvery) {
        const started = performance.now();
        await writer.close();
        const size = (await handle.getFile()).size;
        writer = await handle.createWritable({ keepExistingData: true });
        await writer.seek(size);
        commitEvery = Math.min(60_000, Math.max(5_000, (performance.now() - started) * 20));
        lastCommit = performance.now();
      }
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      useLogFile.setState({ name: undefined, error: message });
      useApp.getState().toast({ tone: "error", title: `Stopped logging to ${handle.name}`, body: message });
      stopWatching();
      writer = undefined;
      handle = undefined;
    }
  });
  return queue;
}

function stopWatching() {
  stopListening?.();
  stopListening = undefined;
  if (timer) clearInterval(timer);
  timer = undefined;
  window.removeEventListener("pagehide", onPageHide);
}

/** Writes the last lines and closes the log. */
export async function stopLogging(): Promise<void> {
  if (!handle) return;
  stopWatching();
  await flush(true);
  handle = undefined;
  useLogFile.setState({ name: undefined });
}
