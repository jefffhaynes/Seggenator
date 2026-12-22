// Picking files on the person's disk: firmware to flash, and logs to write. The File System
// Access API, in Chrome and Edge (which `dseg app` opens), gives a handle that can be read
// again after the file changes and kept between launches; elsewhere the app falls back to a
// plain file input, whose File is a snapshot taken when it was picked.

declare global {
  interface Window {
    showOpenFilePicker?: (options?: {
      id?: string;
      multiple?: boolean;
      excludeAcceptAllOption?: boolean;
      types?: Array<{ description?: string; accept: Record<string, string[]> }>;
    }) => Promise<FileSystemFileHandle[]>;
    showSaveFilePicker?: (options?: {
      id?: string;
      suggestedName?: string;
      types?: Array<{ description?: string; accept: Record<string, string[]> }>;
    }) => Promise<FileSystemFileHandle>;
  }
  interface FileSystemHandle {
    queryPermission?: (descriptor?: { mode?: "read" | "readwrite" }) => Promise<PermissionState>;
    requestPermission?: (descriptor?: { mode?: "read" | "readwrite" }) => Promise<PermissionState>;
  }
  interface DataTransferItem {
    getAsFileSystemHandle?: () => Promise<FileSystemHandle | null>;
  }
}

/** File name extensions of firmware images the debug server can flash: ELF, Intel HEX, raw binary. */
export const FIRMWARE_EXTENSIONS = [".elf", ".axf", ".out", ".hex", ".ihex", ".bin"];

/** What kind of image a file name says it is. ELF files carry symbols for debugging. */
export function firmwareKind(name: string): "elf" | "hex" | "bin" | undefined {
  const lower = name.toLowerCase();
  if ([".elf", ".axf", ".out"].some((x) => lower.endsWith(x))) return "elf";
  if ([".hex", ".ihex"].some((x) => lower.endsWith(x))) return "hex";
  if (lower.endsWith(".bin")) return "bin";
  // A file without an extension, such as Zephyr's "zephyr" or a Make target, is most
  // likely an ELF; the server tells the kinds apart by their contents anyway.
  return /\.[^./\\]+$/.test(lower) ? undefined : "elf";
}

/** Whether the browser can pick files as handles that stay readable. */
export function canPickHandles(): boolean {
  return typeof window.showOpenFilePicker === "function";
}

/** Whether the browser can write a file the person picks, as it is produced. */
export function canSaveHandles(): boolean {
  return typeof window.showSaveFilePicker === "function";
}

/** Asks the person for one firmware file. Undefined when they cancel. */
export async function pickFirmware(): Promise<FileSystemFileHandle | undefined> {
  try {
    const [handle] = await window.showOpenFilePicker!({
      id: "dseg-firmware",
      types: [{ description: "Firmware image (ELF, Intel HEX or binary)", accept: { "application/octet-stream": FIRMWARE_EXTENSIONS } }],
    });
    return handle;
  } catch (e) {
    if (e instanceof DOMException && e.name === "AbortError") return undefined;
    throw e;
  }
}

/**
 * Whether the app may read `handle` now. With `ask`, asks the person if needed, which a
 * browser only allows in response to a click or a key.
 */
export async function canRead(handle: FileSystemFileHandle, ask: boolean): Promise<boolean> {
  if (!handle.queryPermission) return true;
  if ((await handle.queryPermission({ mode: "read" })) === "granted") return true;
  if (!ask || !handle.requestPermission) return false;
  return (await handle.requestPermission({ mode: "read" })) === "granted";
}

/**
 * The files dropped on the page, as handles where the browser offers them. Must be called
 * while the drop event is being handled: the browser empties the data afterwards.
 */
export function droppedFiles(data: DataTransfer): Promise<Array<FileSystemFileHandle | File>> {
  const items = [...data.items].filter((i) => i.kind === "file");
  return Promise.all(
    items.map(async (item) => {
      const file = item.getAsFile();
      const handle = await item.getAsFileSystemHandle?.().catch(() => null);
      if (handle && handle.kind === "file") return handle as FileSystemFileHandle;
      if (!file) throw new Error("The dropped item is not a file.");
      return file;
    }),
  );
}
