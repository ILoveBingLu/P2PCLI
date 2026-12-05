export interface TreeTargetCandidate {
  path: string;
  isDir: boolean;
}

function isWindowsPath(base: string): boolean {
  return /^[a-zA-Z]:/.test(base) || base.startsWith("\\\\") || (base.includes("\\") && !base.includes("/"));
}

export function remotePathSeparator(base: string): "/" | "\\" {
  return isWindowsPath(base) ? "\\" : "/";
}

export function trimTrailingRemoteSep(p: string): string {
  if (!p) return p;
  if (p === "/" || /^[a-zA-Z]:[\\/]?$/.test(p)) {
    return /^[a-zA-Z]:$/.test(p) ? `${p}\\` : p;
  }
  return p.replace(/[\\/]+$/, "");
}

export function parentRemoteDir(p: string): string {
  const sep = remotePathSeparator(p);
  const clean = trimTrailingRemoteSep(p);
  const idx = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"));
  if (idx < 0) return "";
  if (idx === 0) return "/";
  const slice = clean.slice(0, idx);
  if (/^[a-zA-Z]:$/.test(slice)) return `${slice}${sep}`;
  return slice;
}

export function joinRemotePath(base: string, name: string): string {
  const sep = remotePathSeparator(base);
  const cleanName = name.replace(/^[\\/]+/, "");
  if (!cleanName) return base;
  if (!base) return cleanName;
  if (base.endsWith("/") || base.endsWith("\\")) return `${base}${cleanName}`;
  return `${base}${sep}${cleanName}`;
}

export function resolveUploadTargetDir(
  candidate: TreeTargetCandidate | null | undefined,
  fallbackRoot: string,
): string {
  if (!candidate || !candidate.path) return fallbackRoot;
  if (candidate.isDir) return candidate.path;
  return parentRemoteDir(candidate.path) || fallbackRoot;
}

export function toggleTreeSelection(
  current: readonly string[],
  clicked: string,
  orderedPaths: readonly string[],
  opts: { multi?: boolean; range?: boolean; anchor?: string | null },
): { selected: string[]; anchor: string } {
  if (opts.range && opts.anchor) {
    const start = orderedPaths.indexOf(opts.anchor);
    const end = orderedPaths.indexOf(clicked);
    if (start >= 0 && end >= 0) {
      const [lo, hi] = start <= end ? [start, end] : [end, start];
      const slice = orderedPaths.slice(lo, hi + 1);
      if (opts.multi) {
        const merged = new Set(current);
        for (const p of slice) merged.add(p);
        return { selected: [...merged], anchor: opts.anchor };
      }
      return { selected: slice, anchor: opts.anchor };
    }
  }
  if (opts.multi) {
    const next = new Set(current);
    if (next.has(clicked)) next.delete(clicked);
    else next.add(clicked);
    return { selected: [...next], anchor: clicked };
  }
  return { selected: [clicked], anchor: clicked };
}

function isUnderAncestor(path: string, ancestor: string): boolean {
  const norm = (s: string) => {
    const replaced = s.replace(/\\/g, "/");
    return replaced.length > 1 ? replaced.replace(/\/+$/, "") : replaced;
  };
  const a = norm(ancestor);
  const p = norm(path);
  const caseFold = /^[a-zA-Z]:/.test(a) || /^[a-zA-Z]:/.test(p);
  const na = caseFold ? a.toLowerCase() : a;
  const np = caseFold ? p.toLowerCase() : p;
  if (np === na) return true;
  if (na === "/") return np.startsWith("/");
  return np.startsWith(`${na}/`);
}

/**
 * When a user selects both a parent folder and files inside it and pulls,
 * drop the nested paths so Pull transfers the ancestor once without duplicates.
 */
export function dedupePullPaths(paths: readonly string[]): string[] {
  const unique = [...new Set(paths.map((p) => p.trim()).filter(Boolean))];
  unique.sort((a, b) => a.length - b.length);
  const out: string[] = [];
  for (const p of unique) {
    if (!out.some((anc) => isUnderAncestor(p, anc))) {
      out.push(p);
    }
  }
  return out;
}
