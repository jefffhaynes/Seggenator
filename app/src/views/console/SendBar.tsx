// Input for the target's RTT down channels: a shell with history, in text or hex.

import { CornerDownLeft } from "lucide-react";
import { useRef, useState } from "react";
import { RpcError } from "../../api/rpc";
import { send } from "../../store/rtt";
import { Segmented } from "../../ui";

const HISTORY_KEY = "dseg-send-history";

function loadHistory(): string[] {
  try {
    return JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "[]");
  } catch {
    return [];
  }
}

export function SendBar({ downChannels, disabled }: { downChannels: string[]; disabled: boolean }) {
  const [text, setText] = useState("");
  const [channel, setChannel] = useState(0);
  const [mode, setMode] = useState<"text" | "hex">("text");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const history = useRef<string[]>(loadHistory());
  const pos = useRef(-1);

  const submit = async () => {
    if (!text || busy) return;
    if (mode === "hex" && !/^[0-9a-f\s]*$/i.test(text)) {
      setError("Hex bytes only, such as 01 a0 ff");
      return;
    }
    setBusy(true);
    setError(undefined);
    try {
      await send(channel, text, mode === "hex");
      history.current = [text, ...history.current.filter((h) => h !== text)].slice(0, 100);
      localStorage.setItem(HISTORY_KEY, JSON.stringify(history.current));
      pos.current = -1;
      setText("");
    } catch (e) {
      setError(e instanceof RpcError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === "Enter") {
      e.preventDefault();
      void submit();
    } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      const h = history.current;
      if (h.length === 0) return;
      e.preventDefault();
      pos.current = Math.min(Math.max(pos.current + (e.key === "ArrowUp" ? 1 : -1), -1), h.length - 1);
      setText(pos.current < 0 ? "" : h[pos.current]);
    }
  };

  const channels = downChannels.length ? downChannels : ["Terminal"];
  return (
    <div className="sendbar">
      <span className="prompt" aria-hidden="true">
        ›
      </span>
      <input
        className="input mono"
        placeholder={disabled ? "No down channel on this target" : `Send to the target on down channel ${channel}…`}
        value={text}
        disabled={disabled}
        onChange={(e) => {
          setText(e.target.value);
          setError(undefined);
        }}
        onKeyDown={onKeyDown}
        aria-label="Send on an RTT down channel"
        aria-invalid={!!error}
        spellCheck={false}
        autoComplete="off"
      />
      {error && <span className="send-error">{error}</span>}
      <select
        className="input"
        value={channel}
        onChange={(e) => setChannel(Number(e.target.value))}
        aria-label="Down channel"
        disabled={disabled}
      >
        {channels.map((name, i) => (
          <option key={i} value={i}>
            {i} · {name || "unnamed"}
          </option>
        ))}
      </select>
      <Segmented
        label="Input format"
        value={mode}
        onChange={setMode}
        options={[
          { value: "text", label: "Text", title: "Send text with a newline" },
          { value: "hex", label: "Hex", title: "Send raw bytes given as hex" },
        ]}
      />
      <button type="button" className="btn small" onClick={() => void submit()} disabled={disabled || !text || busy}>
        <CornerDownLeft size={13} /> Send
      </button>
    </div>
  );
}
