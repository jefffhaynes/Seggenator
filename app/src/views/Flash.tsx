// Flashing firmware, as a small stand-alone flasher: pick or drop an ELF, Intel HEX or raw
// binary file (or type a path on this computer), choose what happens after programming, and
// flash. The file is read again on every flash, so "Flash again" (F8, also in the top bar)
// programs the latest build, and with "Flash again when the file changes" each new build
// goes in by itself. The chip can also be erased.

import {
  Bug,
  CircleAlert,
  Eraser,
  CircleCheck,
  Cpu,
  FileCode2,
  FolderOpen,
  History,
  LoaderCircle,
  TerminalSquare,
  Upload,
  X,
  Zap,
} from "lucide-react";
import { useEffect, useRef, useState, type DragEvent } from "react";
import type { AfterFlash } from "../api/generated";
import { canPickHandles, droppedFiles, FIRMWARE_EXTENSIONS, firmwareKind, pickFirmware } from "../lib/files";
import { ago, byteSize } from "../lib/format";
import { useApp } from "../store/app";
import {
  cancelFlash,
  chooseFile,
  chooseHandle,
  choosePath,
  chooseRecent,
  clearSource,
  eraseChip,
  flash,
  flashStart,
  forgetRecent,
  loadSymbols,
  useFlash,
  type FlashRun,
  type Source,
} from "../store/flash";
import { IconButton, Segmented } from "../ui";

const KIND_LABEL = { elf: "ELF", hex: "Intel HEX", bin: "raw binary" } as const;

const AFTER: Array<{ value: AfterFlash; label: string; title: string }> = [
  { value: "run", label: "Run", title: "Reset the target and let it run" },
  { value: "run_to_main", label: "Run to main", title: "Reset, run to the start of main, and halt there" },
  { value: "reset_halt", label: "Reset and halt", title: "Reset and halt at the reset vector" },
  { value: "halt", label: "Halt", title: "Leave the core halted where the flash loader left it" },
];

/** Re-renders every so often, for text such as "5 min ago". */
function useNow(ms = 15_000) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(t);
  }, [ms]);
  return now;
}

export function Flash() {
  const { session, status, chip, state, setView } = useApp();
  const { source, run, recents } = useFlash();
  const running = run?.state === "running";
  const [confirmErase, setConfirmErase] = useState(false);
  const chipName = chip?.name ?? status?.chip?.name ?? "the target";
  const kind = source ? firmwareKind(source.name) : undefined;
  const probe = useApp((s) => s.sessions.find((x) => x.session === s.session)?.probe);

  return (
    <div className="page flash-page">
      <h1>Flash firmware</h1>
      {session ? (
        <p className="lede target-line">
          <Cpu size={14} />
          <span>
            Programs <b>{chipName}</b>
            {probe ? <> on {probe.replace(/^probe:/, "")}</> : null}
            {state?.vtref_v !== undefined && state?.vtref_v !== null ? (
              <>
                {" "}
                at <span className="vtref" data-ok={state.vtref_v > 0.5}>{state.vtref_v.toFixed(2)} V</span>
              </>
            ) : null}
            .
          </span>
          <button type="button" className="btn ghost small" onClick={() => setView("probes")}>
            Change target
          </button>
        </p>
      ) : (
        <div className="callout warn" style={{ margin: "8px 0 20px", display: "flex", alignItems: "center", gap: 12 }}>
          <span style={{ flex: 1 }}>No target is open. Open a session on a probe to flash it.</span>
          <button type="button" className="btn small" onClick={() => setView("probes")}>
            Probes and targets
          </button>
        </div>
      )}

      <FilePicker source={source} disabled={running} />
      <Options source={source} />

      <div className="flash-actions">
        <button
          type="button"
          className="btn primary large"
          disabled={!source || !session || running}
          onClick={() => void flash()}
          title="Flash (F8)"
        >
          {running ? <LoaderCircle size={16} className="spin" /> : <Zap size={16} />}
          {running ? "Flashing…" : "Flash"}
          {!running && <kbd>F8</kbd>}
        </button>
        <button
          type="button"
          className="btn"
          disabled={!source || !session || running || kind !== "elf"}
          onClick={() => void loadSymbols()}
          title={
            kind === "elf"
              ? "Use the file's symbols and source lines for a target that already runs it"
              : "Only an ELF file carries symbols"
          }
        >
          Load symbols only
        </button>
        {running && run?.job && (
          <button type="button" className="btn ghost" onClick={() => void cancelFlash()}>
            Cancel
          </button>
        )}
        <span className="spacer" />
        {confirmErase ? (
          <span className="erase-confirm" role="group" aria-label="Confirm erasing">
            Erase all flash on {chipName}?
            <button
              type="button"
              className="btn danger"
              onClick={() => {
                setConfirmErase(false);
                void eraseChip();
              }}
            >
              Erase
            </button>
            <button type="button" className="btn ghost" onClick={() => setConfirmErase(false)}>
              Keep it
            </button>
          </span>
        ) : (
          <button type="button" className="btn ghost" disabled={!session || running} onClick={() => setConfirmErase(true)}>
            <Eraser size={14} /> Erase chip…
          </button>
        )}
      </div>

      {run && <RunPanel run={run} />}

      {recents.length > 0 && <Recents current={source?.id} disabled={running} />}
    </div>
  );
}

function FilePicker({ source, disabled }: { source?: Source; disabled: boolean }) {
  const facts = useFlash((s) => s.facts);
  const baseModified = useFlash((s) => s.baseModified);
  const input = useRef<HTMLInputElement>(null);
  const [over, setOver] = useState(false);
  const [path, setPath] = useState(() => localStorage.getItem("dseg-image") ?? "");
  const [problem, setProblem] = useState<string>();
  useNow();

  const choose = async () => {
    setProblem(undefined);
    if (!canPickHandles()) {
      input.current?.click();
      return;
    }
    try {
      const handle = await pickFirmware();
      if (handle) await chooseHandle(handle);
    } catch (e) {
      setProblem(e instanceof Error ? e.message : String(e));
    }
  };

  const onDrop = (e: DragEvent) => {
    e.preventDefault();
    setOver(false);
    if (disabled) return;
    setProblem(undefined);
    droppedFiles(e.dataTransfer)
      .then(async ([first]) => {
        if (!first) return;
        if (!firmwareKind(first.name)) {
          setProblem(`${first.name} is not a firmware image. The flasher takes ELF, Intel HEX and raw binary files (${FIRMWARE_EXTENSIONS.join(", ")}).`);
          return;
        }
        if (first instanceof File) await chooseFile(first);
        else await chooseHandle(first);
      })
      .catch((err: unknown) => setProblem(err instanceof Error ? err.message : String(err)));
  };

  const changed = source?.kind === "handle" && facts && baseModified !== undefined && facts.lastModified !== baseModified;

  return (
    <section
      className="card dropzone"
      data-over={over}
      data-empty={!source}
      aria-label="Firmware file"
      onDragOver={(e) => {
        e.preventDefault();
        e.dataTransfer.dropEffect = disabled ? "none" : "copy";
        setOver(true);
      }}
      onDragLeave={() => setOver(false)}
      onDrop={onDrop}
    >
      <input
        ref={input}
        type="file"
        accept={FIRMWARE_EXTENSIONS.join(",")}
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          if (file) void chooseFile(file);
          e.target.value = "";
        }}
      />
      {source ? (
        <div className="file-row">
          <FileCode2 size={28} className="file-icon" />
          <div className="file-text">
            <div className="file-name">
              {source.name}
              {changed && <span className="badge accent">new build</span>}
            </div>
            <div className="meta">
              {source.kind === "path" ? (
                <>
                  {KIND_LABEL[firmwareKind(source.name) ?? "elf"]} on this computer · <span className="mono">{source.path}</span>
                </>
              ) : (
                <>
                  {KIND_LABEL[firmwareKind(source.name) ?? "elf"]} ·{" "}
                  {facts ? `${byteSize(facts.size)} · built ${ago(facts.lastModified)}` : "not read yet"}
                  {source.kind === "file" && " · a copy taken when picked: choose it again after a rebuild"}
                </>
              )}
            </div>
          </div>
          <button type="button" className="btn" disabled={disabled} onClick={() => void choose()}>
            <FolderOpen size={14} /> Choose another…
          </button>
          <IconButton label="Clear" small disabled={disabled} onClick={clearSource}>
            <X size={14} />
          </IconButton>
        </div>
      ) : (
        <div className="drop-empty">
          <Upload size={26} className="faint" />
          <div>
            <b>Drop a firmware file here</b>
            <div className="meta">An ELF (with debug information, for source-level debugging), Intel HEX or raw binary file</div>
          </div>
          <button type="button" className="btn primary" onClick={() => void choose()}>
            <FolderOpen size={14} /> Choose file…
          </button>
        </div>
      )}
      <form
        className="path-row"
        onSubmit={(e) => {
          e.preventDefault();
          if (path.trim()) void choosePath(path.trim());
        }}
      >
        <span className="faint">or a path on this computer</span>
        <input
          className="input mono"
          value={path}
          onChange={(e) => setPath(e.target.value)}
          placeholder="/path/to/build/firmware.elf"
          aria-label="Path of the firmware file on this computer"
          spellCheck={false}
        />
        <button type="submit" className="btn" disabled={!path.trim() || disabled}>
          Use
        </button>
      </form>
      {problem && (
        <p className="err" role="alert" style={{ margin: "8px 0 0" }}>
          {problem}
        </p>
      )}
    </section>
  );
}

function Options({ source }: { source?: Source }) {
  const { then, verify, watch, baseAddress, set } = useFlash();
  // Subscribing to the chip draws the placeholder again once chip.info has answered.
  const start = useApp((s) => (s.chip ? flashStart() : undefined));
  const canWatch = source?.kind === "handle";
  const raw = source && firmwareKind(source.name) === "bin";
  return (
    <section className="flash-options" aria-label="Flash options">
      {raw && (
        <label className="option">
          <span className="option-label">Load address</span>
          <input
            className="input mono"
            style={{ width: 130 }}
            value={baseAddress}
            onChange={(e) => set({ baseAddress: e.target.value })}
            placeholder={start ?? "0x08000000"}
            spellCheck={false}
            aria-describedby="base-help"
          />
          <span id="base-help" className="faint">
            A raw binary has no addresses of its own.{start ? " Left empty, the start of flash." : ""}
          </span>
        </label>
      )}
      <div className="option">
        <span className="option-label">After flashing</span>
        <Segmented label="After flashing" value={then} options={AFTER} onChange={(v) => set({ then: v })} />
      </div>
      <label className="check">
        <input type="checkbox" checked={verify} onChange={(e) => set({ verify: e.target.checked })} />
        Verify by reading flash back
      </label>
      <label className="check" title={canWatch ? undefined : "Needs a file picked or dropped in this window, which the app can read again"}>
        <input type="checkbox" checked={watch && canWatch} disabled={!canWatch} onChange={(e) => set({ watch: e.target.checked })} />
        Flash again when the file changes
      </label>
    </section>
  );
}

function RunPanel({ run }: { run: FlashRun }) {
  const setView = useApp((s) => s.setView);
  if (run.state === "running") {
    const pct = Math.round(run.fraction * 100);
    return (
      <section className="card flash-run" aria-live="polite">
        <div className="run-head">
          <span className="stage">{run.stage}</span>
          <span className="faint">{run.message}</span>
          <span className="spacer" />
          <span className="pct">{pct}%</span>
        </div>
        <progress max={1} value={run.fraction} aria-label={`Flashing ${run.name}: ${run.stage}, ${pct}%`} />
        {run.trigger === "file changed" && <p className="faint">Started because {run.name} changed on disk.</p>}
        {run.action === "erase" && <p className="faint">Erasing all flash on {run.name}.</p>}
      </section>
    );
  }
  if (run.state === "failed" || run.state === "cancelled") {
    return (
      <section className="card flash-run" data-tone="error" role="alert">
        <h3>
          <CircleAlert size={18} />
          {run.action === "erase"
            ? run.state === "cancelled"
              ? `Cancelled erasing ${run.name}`
              : `Could not erase ${run.name}`
            : run.state === "cancelled"
              ? `Cancelled flashing ${run.name}`
              : `Could not flash ${run.name}`}
        </h3>
        <p>
          {run.state === "cancelled"
            ? run.action === "erase"
              ? "Flash may be partly erased."
              : "Flash may be partly programmed. Flash again before running the target."
            : run.error}
        </p>
        {run.hint && <p className="faint">{run.hint}</p>}
      </section>
    );
  }
  const r = run.result ?? {};
  const seconds = (r.duration_ms ?? (run.finishedAt ?? run.startedAt) - run.startedAt) / 1000;
  if (run.action === "erase") {
    return (
      <section className="card flash-run" data-tone="success" aria-live="polite">
        <h3>
          <CircleCheck size={18} />
          Erased {r.erased === "all" || !r.erased ? `all flash on ${run.name}` : r.erased}
          <span className="faint when">{new Date(run.finishedAt ?? run.startedAt).toLocaleTimeString()}</span>
        </h3>
        <dl className="stats">
          <div>
            <dt>Sectors erased</dt>
            <dd>{r.erased === "all" ? "All, at once" : (r.sectors_erased ?? "—")}</dd>
          </div>
          <div>
            <dt>Time</dt>
            <dd>{seconds.toFixed(1)} s</dd>
          </div>
        </dl>
        <p className="faint then">The core is halted. Flash firmware before running it.</p>
      </section>
    );
  }
  const speed = r.bytes && seconds > 0 ? r.bytes / seconds : undefined;
  const failedVerify = r.verified === false;
  const unchanged = r.bytes === 0 && !r.sectors_erased && !!r.sectors_skipped;
  return (
    <section className="card flash-run" data-tone={failedVerify ? "error" : "success"} aria-live="polite">
      <h3>
        {failedVerify ? <CircleAlert size={18} /> : <CircleCheck size={18} />}
        {failedVerify
          ? `Flashed ${run.name}, but verification failed`
          : unchanged
            ? `${run.name} is already in flash: nothing to program`
            : `Flashed ${run.name}`}
        <span className="faint when">{new Date(run.finishedAt ?? run.startedAt).toLocaleTimeString()}</span>
      </h3>
      <dl className="stats">
        <div>
          <dt>Programmed</dt>
          <dd>{r.bytes !== undefined ? byteSize(r.bytes) : "—"}</dd>
        </div>
        <div>
          <dt>Sectors erased</dt>
          <dd>
            {r.sectors_erased ?? "—"}
            {!!r.sectors_skipped && <span className="faint"> · {r.sectors_skipped} unchanged</span>}
          </dd>
        </div>
        <div>
          <dt>Time</dt>
          <dd>
            {seconds.toFixed(1)} s{speed ? <span className="faint"> · {byteSize(speed)}/s</span> : null}
          </dd>
        </div>
        <div>
          <dt>Verified</dt>
          <dd>{r.verified === true ? "Yes" : r.verified === false ? <span className="err">Failed</span> : "Skipped"}</dd>
        </div>
      </dl>
      {r.then && <p className="faint then">Target {r.then}.</p>}
      <div className="actions">
        <button type="button" className="btn" onClick={() => setView("console")}>
          <TerminalSquare size={14} /> Console
        </button>
        <button type="button" className="btn" onClick={() => setView("debug")}>
          <Bug size={14} /> Debug
        </button>
      </div>
    </section>
  );
}

function Recents({ current, disabled }: { current?: string; disabled: boolean }) {
  const recents = useFlash((s) => s.recents);
  const [missing, setMissing] = useState<string>();
  useNow();
  return (
    <section className="recents" aria-label="Recent files">
      <h2>
        <History size={14} /> Recent
      </h2>
      <ul>
        {recents.map((r) => (
          <li key={r.id} data-current={r.id === current}>
            <button
              type="button"
              className="recent"
              disabled={disabled || r.id === current}
              onClick={() =>
                void chooseRecent(r).then((ok) => setMissing(ok ? undefined : r.id))
              }
              title={r.path ?? "A file picked in this app"}
            >
              <span className="name">{r.name}</span>
              <span className="where faint mono">{r.path ?? "picked file"}</span>
              <span className="faint">
                {missing === r.id ? "no longer available" : `${r.outcome} · ${ago(r.flashedAt)}`}
              </span>
            </button>
            <IconButton label={`Forget ${r.name}`} small onClick={() => forgetRecent(r.id)}>
              <X size={13} />
            </IconButton>
          </li>
        ))}
      </ul>
    </section>
  );
}
