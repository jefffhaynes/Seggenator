// The message of a log line without the prefix that the console shows in columns of its
// own. The server classifies a text line (target timestamp, level, module) without changing
// its text, so a Zephyr line "[00:00:01.234,567] <err> i2c: timeout" arrives with level
// "error", module "i2c" and the whole line as text; shown as is, the level and module would
// appear twice.

interface Classified {
  text: string;
  level?: string | null;
  module?: string | null;
  target_time?: string | null;
}

const LEVEL = "(?:fatal|critical|crit|error|err|warning|warn|wrn|notice|info|inf|debug|dbg|trace|trc|verbose|vrb|[EFWINDTV])";

/** Prefixes of the log styles the server recognises, each up to where the message starts. */
const PREFIXES = [
  // Zephyr: [00:00:01.234,567] <err> i2c: timeout
  /^(?:\[[0-9:.,]+\]\s+)?<(?:err|wrn|inf|dbg)>\s+[\w./-]+:\s+/,
  // ESP-IDF: E (1234) wifi: disconnected
  /^[EWIDV] \(\d+\) [^:\s]+:\s+/,
  // Rust env_logger: [2026-12-20T02:31:07Z WARN  app::motor] stall
  /^\[\S+\s+(?:ERROR|WARN|INFO|DEBUG|TRACE)\s+[\w:]+\]\s+/,
];

/** A level token as other styles print it: [ERROR], <E>, ERROR:, ERROR followed by a space. */
const GENERIC_LEVEL = new RegExp(`^(?:\\[\\s*${LEVEL}\\s*\\]|<${LEVEL}>|${LEVEL}:|${LEVEL}(?=\\s))\\s*`, "i");

/** A leading target timestamp: "[ 12.5]", "0.512", "00:01:02.345". */
const LEADING_TIME = /^\[?\s*(?:\d+:)*\d+(?:[.,]\d+)?\s*\]?\s+/;

function escapeRe(s: string) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * The text after the timestamp, level and module that classification found, or the whole
 * text when its prefix is not one the console recognises.
 */
export function messageText(line: Classified): string {
  const { text } = line;
  if (!line.level && !line.module && !line.target_time) return text;
  const trimmed = text.trimStart();
  for (const re of PREFIXES) {
    const m = re.exec(trimmed);
    if (m) return trimmed.slice(m[0].length) || text;
  }
  let rest = trimmed;
  if (line.target_time) {
    const m = LEADING_TIME.exec(rest);
    if (m) rest = rest.slice(m[0].length);
  }
  if (line.level) {
    const m = GENERIC_LEVEL.exec(rest);
    if (!m) return text;
    rest = rest.slice(m[0].length);
  }
  if (line.module) {
    const m = new RegExp(`^(?:\\[${escapeRe(line.module)}\\]|${escapeRe(line.module)}:)\\s*`).exec(rest);
    if (m) rest = rest.slice(m[0].length);
  }
  return rest || text;
}

/**
 * A regular expression that matches lines like this one: its module and message, with
 * numbers free to differ, so "Halt when this appears" catches the next "stall at 1312 rpm"
 * after seeing "stall at 1200 rpm". Timestamps are left out, since they never repeat.
 */
export function lookalikePattern(line: Classified, maxLength = 80): string {
  const message = messageText(line).trim().slice(0, maxLength);
  const parts = message.split(/(\d+(?:[.,]\d+)?)/);
  const body = parts
    .map((part, i) => (i % 2 === 1 ? "[\\d.,]+" : escapeRe(part)))
    .join("")
    .replace(/\s+/g, "\\s+");
  return line.module ? `${escapeRe(line.module)}.*${body}` : body;
}
