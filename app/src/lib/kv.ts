// A small key-value store in IndexedDB, for what localStorage cannot hold, such as file
// handles, which the browser can store but not turn into text.

const DATABASE = "dseg-app";
const STORE = "kv";

let database: Promise<IDBDatabase> | undefined;

function open(): Promise<IDBDatabase> {
  database ??= new Promise((resolve, reject) => {
    const request = indexedDB.open(DATABASE, 1);
    request.addEventListener("upgradeneeded", () => request.result.createObjectStore(STORE));
    request.addEventListener("success", () => resolve(request.result));
    request.addEventListener("error", () => reject(request.error));
  });
  return database;
}

async function run<T>(mode: IDBTransactionMode, op: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const db = await open();
  return new Promise((resolve, reject) => {
    const request = op(db.transaction(STORE, mode).objectStore(STORE));
    request.addEventListener("success", () => resolve(request.result));
    request.addEventListener("error", () => reject(request.error));
  });
}

export const kv = {
  get<T>(key: string): Promise<T | undefined> {
    return run("readonly", (s) => s.get(key) as IDBRequest<T | undefined>);
  },
  async set(key: string, value: unknown): Promise<void> {
    await run("readwrite", (s) => s.put(value, key));
  },
  async delete(key: string): Promise<void> {
    await run("readwrite", (s) => s.delete(key));
  },
};
