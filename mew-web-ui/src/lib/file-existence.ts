import { getClient } from "./client-ref";

const checks = new Map<string, Promise<boolean>>();
const pendingProbes = new Map<string, number>();

function probeKey(sessionId: string, path: string): string {
  return `${sessionId}\u0000${path}`;
}

/** Return true when a `file-preview` event belongs to an in-flight `fileExists` probe. */
export function consumeFileExistenceProbe(sessionId: string | undefined, path: string): boolean {
  if (!sessionId) return false;
  const key = probeKey(sessionId, path);
  const count = pendingProbes.get(key) ?? 0;
  if (count <= 0) return false;
  if (count === 1) pendingProbes.delete(key);
  else pendingProbes.set(key, count - 1);
  return true;
}

/** Invalidate cached existence checks when the workspace filesystem changes. */
export function invalidateFileExistenceCache(sessionId: string | null | undefined, paths?: string[]): void {
  if (!sessionId) return;
  const prefix = `${sessionId}\u0000`;
  if (!paths || paths.length === 0) {
    for (const key of checks.keys()) {
      if (key.startsWith(prefix)) checks.delete(key);
    }
    return;
  }
  for (const path of paths) {
    checks.delete(probeKey(sessionId, path));
  }
}

/** Clear all cached existence checks (for example on daemon node switch). */
export function clearFileExistenceCache(): void {
  checks.clear();
  pendingProbes.clear();
}

/** Ask the daemon for a one-byte preview; an error means the path is not openable. */
export function fileExists(sessionId: string | null, path: string): Promise<boolean> {
  if (!sessionId) return Promise.resolve(false);
  const client = getClient();
  if (!client) return Promise.resolve(false);
  const key = probeKey(sessionId, path);
  const existing = checks.get(key);
  if (existing) return existing;

  const check = new Promise<boolean>((resolve) => {
    let done = false;
    let probeTracked = false;
    const finish = (exists: boolean, transient = false) => {
      if (done) return;
      done = true;
      window.clearTimeout(timer);
      if (probeTracked) {
        const count = pendingProbes.get(key) ?? 0;
        if (count <= 1) pendingProbes.delete(key);
        else pendingProbes.set(key, count - 1);
      }
      client.off("file-preview", receive);
      if (transient) checks.delete(key);
      resolve(exists);
    };
    const receive = (data: { session_id?: string; path: string; error?: string }) => {
      if (data.session_id !== sessionId || data.path !== path) return;
      probeTracked = false;
      finish(!data.error);
    };
    const timer = window.setTimeout(() => finish(false, true), 5000);
    client.on("file-preview", receive);
    pendingProbes.set(key, (pendingProbes.get(key) ?? 0) + 1);
    probeTracked = true;
    try { client.readFilePreview(sessionId, path, 1); }
    catch { finish(false, true); }
  });

  checks.set(key, check);
  return check;
}
