// Friends (Pharos 1:1): thin wrappers over the `pharos_*` commands (src-tauri/src/pharos.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Status = "Queued" | "OnRelay" | "Delivered" | "Received";

export interface Me {
  name: string;
  fingerprint: string;
  id: string;
  relay: string | null;
  /** This Enigma holds the owner's code of its Relay: its status can be shown. */
  relay_owner?: boolean;
}
/** How full your own Relay is: totals only (pharos_node::relay::Status). */
export interface RelayStatus {
  name: string;
  version: string;
  up_secs: number;
  mailboxes: number;
  messages: number;
  message_bytes: number;
  oldest_message_secs: number | null;
  records: number;
  pairings: number;
  max_mailboxes: number;
  message_ttl_days: number;
  database_bytes: number;
  disk_free_bytes: number | null;
  disk_encrypted: boolean;
}
export interface Friend {
  id: string;
  name: string;
  fingerprint: string;
  relay: string | null;
  last_seen_secs: number | null;
  /** From before post-quantum encryption: pair again to write to them. */
  needs_pairing?: boolean;
}
export interface Msg {
  id: string;
  friend: string;
  /** Empty for a picture. */
  text: string;
  sent_ms: number;
  status: Status;
  image?: { mime: string; bytes: number } | null;
}
export interface Scan {
  friend: string;
  name: string;
  /** Send this back to the friend as text: it could not be left on their Relay. */
  reply: string | null;
}
export interface Card {
  /** For the QR code: short. Works while Enigma runs, once, for a day. */
  code: string;
  /** The whole card, to send as text; too long for a QR code. */
  text: string;
}

export const start = (name?: string) => invoke<Me>("pharos_start", { name: name ?? null });
export const me = () => invoke<Me>("pharos_me");
export const setName = (name: string) => invoke<Me>("pharos_set_name", { name });
/** `text`: a Relay code (`pharos-relay:…`, from its page) or its .onion address; empty for none. */
export const setRelay = (text: string | null) => invoke<Me>("pharos_set_relay", { text });
/** Asked of the Relay over Tor, with its owner's code: it can take a while. */
export const relayStatus = () => invoke<RelayStatus>("pharos_relay_status");

/** 1536 → "1.5 KB". Powers of 1024, one decimal below 10. */
export function bytesText(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${i > 0 && v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

/** Seconds as its two largest parts: [3, "d", 4, "h"], [5, "h", 12, "min"], [0, "min"]. */
export function spanParts(secs: number): (number | "d" | "h" | "min")[] {
  const min = Math.floor(secs / 60);
  const [d, h, m] = [Math.floor(min / 1440), Math.floor((min % 1440) / 60), min % 60];
  if (d > 0) return [d, "d", h, "h"];
  if (h > 0) return [h, "h", m, "min"];
  return [m, "min"];
}
export const card = () => invoke<Card>("pharos_card");
export const scan = (text: string) => invoke<Scan>("pharos_scan", { text });
export const accept = (text: string) => invoke<string>("pharos_accept", { text });
export const friends = () => invoke<Friend[]>("pharos_friends");
export const messages = (friend: string) => invoke<Msg[]>("pharos_messages", { friend });
export const send = (friend: string, text: string) => invoke<string>("pharos_send", { friend, text });
/** A picture, already made small enough (friends/shrink.ts); `data` is base64. */
export const sendImage = (friend: string, mime: string, data: string) =>
  invoke<string>("pharos_send_image", { friend, mime, data });
/** A picture message's bytes, as a data URL to show. */
export async function imageUrl(id: string): Promise<string> {
  const r = await invoke<{ mime: string; data: string }>("pharos_image", { id });
  return `data:${r.mime};base64,${r.data}`;
}
export const remove = (friend: string) => invoke<void>("pharos_remove", { friend });
export const sync = () => invoke<void>("pharos_sync");

/** Live updates from the engine; returns one function that stops all three. */
export async function onEvents(h: {
  message: (m: Msg) => void;
  status: (s: { id: string; status: Status }) => void;
  friends: () => void;
}): Promise<UnlistenFn> {
  const u = await Promise.all([
    listen<Msg>("pharos://message", (e) => h.message(e.payload)),
    listen<{ id: string; status: Status }>("pharos://status", (e) => h.status(e.payload)),
    listen("pharos://friends", () => h.friends()),
  ]);
  return () => u.forEach((f) => f());
}

/** "pharos-pair:…" (the QR), "pharos-card:…", "pharos-reply:…",
 *  "pharos-relay:…" or "pharos-owner:…" (a Relay too: its owner's code): what
 *  a scanned or pasted text is. Any case: a QR reader may upper-case it all. */
export function kindOf(text: string): "pair" | "card" | "reply" | "relay" | null {
  const t = text.trim().toLowerCase();
  if (t.startsWith("pharos-pair:")) return "pair";
  if (t.startsWith("pharos-card:")) return "card";
  if (t.startsWith("pharos-reply:")) return "reply";
  if (t.startsWith("pharos-relay:") || t.startsWith("pharos-owner:")) return "relay";
  return null;
}
