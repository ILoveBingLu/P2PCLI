export const CONNECT_TICKET_PREFIX = "p2pcli://connect";

export function isConnectTicket(value: string): boolean {
  return value.trim().toLowerCase().startsWith(CONNECT_TICKET_PREFIX);
}

export function normalizeConnectTicket(value: string): string {
  return value.trim();
}

export interface ConnectTicketPreview {
  endpointId: string;
  hintsCount: number;
  code: string | null;
}

export function parseConnectTicketPreview(raw: string): ConnectTicketPreview | null {
  const trimmed = raw.trim();
  if (!isConnectTicket(trimmed)) return null;
  try {
    const u = new URL(trimmed);
    const id = (u.searchParams.get("id") ?? "").trim();
    if (!id) return null;
    const hintsRaw = (u.searchParams.get("hints") ?? "").trim();
    const hintsCount = hintsRaw
      ? hintsRaw.split(",").map((s) => s.trim()).filter(Boolean).length
      : 0;
    const code = (u.searchParams.get("code") ?? "").trim() || null;
    return { endpointId: id, hintsCount, code };
  } catch {
    return null;
  }
}
