import { describe, it, expect, vi, beforeEach } from "vitest";
import { mount, flushPromises } from "@vue/test-utils";
import { i18n } from "../../src/i18n";

const calls: [string, unknown][] = [];
const replies: Record<string, unknown> = {};
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (cmd: string, args: unknown) => {
    calls.push([cmd, args]);
    const r = replies[cmd];
    if (r instanceof Error) throw r;
    return typeof r === "function" ? (r as (a: unknown) => unknown)(args) : r;
  },
}));
const listeners: Record<string, (e: { payload: unknown }) => void> = {};
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (e: { payload: unknown }) => void) => {
    listeners[name] = cb;
    return () => delete listeners[name];
  },
}));

vi.mock("../../src/friends/shrink", async (orig) => ({
  ...(await orig<typeof import("../../src/friends/shrink")>()),
  // jsdom has no canvas: the search itself is tested in shrink.test.ts.
  shrink: async (f: Blob) => ({ mime: "image/webp", blob: new Blob([new Uint8Array([82, 73, 70, 70])], { type: "image/webp" }), width: 1280, height: 720, _from: f }),
}));
globalThis.URL.createObjectURL ??= () => "blob:preview";
globalThis.URL.revokeObjectURL ??= () => {};

import EnigmaFriendsView from "../../src/views/EnigmaFriendsView.vue";

const ME = { name: "Alice", fingerprint: "AAAA BBBB CCCC DDDD EEEE FFFF", id: "a1", relay: null };
const BOB = { id: "b0", name: "Bob", fingerprint: "BBBB", relay: null, last_seen_secs: null };

beforeEach(() => {
  calls.length = 0;
  for (const k of Object.keys(replies)) delete replies[k];
  replies.pharos_start = ME;
  replies.pharos_friends = [];
  replies.pharos_messages = [];
});

function view() {
  return mount(EnigmaFriendsView, { global: { plugins: [i18n], stubs: { QrScannerModal: true, OyaQrCode: true, OyaModal: { props: ["open"], template: '<div v-if="open"><slot /></div>' } } } });
}

describe("Friends", () => {
  it("starts the engine and shows who you are", async () => {
    const w = view();
    await flushPromises();
    expect(calls[0][0]).toBe("pharos_start");
    expect(w.get("[data-testid=me-name]").text()).toBe("Alice");
  });

  it("pairs from a pasted card and shows the reply when there is no Relay", async () => {
    replies.pharos_card = { code: "pharos-pair:MINE", text: "pharos-card:MINE" };
    replies.pharos_scan = { friend: "b0", name: "Bob", reply: "pharos-reply:BACK" };
    const w = view();
    await flushPromises();
    await w.get("[data-testid=add-friend]").trigger("click");
    await flushPromises();
    replies.pharos_friends = [BOB];
    await w.get("[data-testid=paste] input, [data-testid=paste]").setValue("pharos-card:THEIRS");
    await w.get("[data-testid=use-paste]").trigger("click");
    await flushPromises();
    expect(calls.find(([c]) => c === "pharos_scan")?.[1]).toEqual({ text: "pharos-card:THEIRS" });
    expect(w.get("[data-testid=pair-note]").text()).toContain("Bob");
    expect(w.html()).toContain("pharos-reply:BACK");
    expect(w.find("[data-testid=friend-Bob]").exists()).toBe(true);
  });

  it("shows the short code as the QR, and pairs from a scanned code with no reply to show", async () => {
    replies.pharos_card = { code: "pharos-pair:MINE", text: "pharos-card:MINE" };
    replies.pharos_scan = { friend: "b0", name: "Bob", reply: null };
    const w = view();
    await flushPromises();
    await w.get("[data-testid=add-friend]").trigger("click");
    await flushPromises();
    // The QR holds the code; the whole card is only offered as text.
    expect(w.get("oya-qr-code-stub").attributes("value")).toBe("pharos-pair:MINE");
    expect(w.get("[data-testid=my-card-text]").html()).toContain("pharos-card:MINE");
    replies.pharos_friends = [BOB];
    await w.get("[data-testid=paste] input, [data-testid=paste]").setValue("PHAROS-PAIR:THEIRS");
    await w.get("[data-testid=use-paste]").trigger("click");
    await flushPromises();
    expect(calls.find(([c]) => c === "pharos_scan")?.[1]).toEqual({ text: "PHAROS-PAIR:THEIRS" });
    expect(w.get("[data-testid=pair-note]").text()).toBe(i18n.global.t("friends.paired", { name: "Bob" }));
    expect(w.findAll("oya-qr-code-stub").length).toBe(1);
  });

  it("marks a friend from before post-quantum encryption and does not let you write to them", async () => {
    replies.pharos_friends = [{ ...BOB, needs_pairing: true }];
    const w = view();
    await flushPromises();
    expect(w.get("[data-testid=needs-pairing-Bob]").text()).toBe(i18n.global.t("friends.needsPairing"));
    expect(w.get("[data-testid=pair-again]").text()).toContain("Bob");
    await w.get("[data-testid=compose] textarea, [data-testid=compose]").setValue("hi Bob");
    expect(w.get("[data-testid=send]").attributes("disabled")).toBeDefined();
  });

  it("refuses text that is neither a card nor a reply", async () => {
    replies.pharos_card = { code: "pharos-pair:MINE", text: "pharos-card:MINE" };
    const w = view();
    await flushPromises();
    await w.get("[data-testid=add-friend]").trigger("click");
    await w.get("[data-testid=paste] input, [data-testid=paste]").setValue("hello");
    await w.get("[data-testid=use-paste]").trigger("click");
    await flushPromises();
    expect(w.get("[data-testid=pair-note]").text()).toBe(i18n.global.t("friends.notACard"));
    expect(calls.some(([c]) => c === "pharos_scan" || c === "pharos_accept")).toBe(false);
  });

  it("sends a short message, and shows statuses as they arrive", async () => {
    replies.pharos_friends = [BOB];
    replies.pharos_send = "m1";
    const w = view();
    await flushPromises();
    const box = w.get("[data-testid=compose] textarea, [data-testid=compose]");
    await box.setValue("x".repeat(1001));
    expect(w.get("[data-testid=send]").attributes("disabled")).toBeDefined();
    await box.setValue("hi Bob");
    await w.get("[data-testid=send]").trigger("click");
    await flushPromises();
    expect(calls.find(([c]) => c === "pharos_send")?.[1]).toEqual({ friend: "b0", text: "hi Bob" });
    listeners["pharos://message"]({ payload: { id: "m1", friend: "b0", text: "hi Bob", sent_ms: 0, status: "Queued" } });
    await flushPromises();
    expect(w.find("[data-testid=status-Queued]").exists()).toBe(true);
    listeners["pharos://status"]({ payload: { id: "m1", status: "Delivered" } });
    await flushPromises();
    expect(w.find("[data-testid=status-Delivered]").exists()).toBe(true);
  });

  it("on a phone, shows the list or one conversation, with a way back", async () => {
    replies.pharos_friends = [BOB];
    const w = view();
    await flushPromises();
    // The first friend is preselected for wide screens, but a phone starts on the list.
    expect(w.get("[data-testid=friends-list]").classes()).toContain("flex");
    expect(w.get("[data-testid=conversation]").classes()).toContain("hidden");
    await w.get("[data-testid=friend-Bob]").trigger("click");
    await flushPromises();
    expect(w.get("[data-testid=friends-list]").classes()).toContain("hidden");
    expect(w.get("[data-testid=conversation]").classes()).toContain("flex");
    await w.get("[data-testid=back]").trigger("click");
    expect(w.get("[data-testid=friends-list]").classes()).toContain("flex");
  });

  it("connects to a Relay from the code on its page, and shows it", async () => {
    const onion = "fivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivjcrid.onion";
    replies.pharos_set_relay = (a: unknown) => ({ ...ME, relay: (a as { text: string }).text ? onion : null });
    const w = view();
    await flushPromises();
    expect(w.get("[data-testid=me-relay]").text()).toBe(i18n.global.t("friends.relayNone"));
    await w.get("button[aria-label='You and your Relay']").trigger("click");
    await w.get("[data-testid=relay-field] input, input[data-testid=relay-field]").setValue("  pharos-relay:AEVCUKRK  ");
    await w.get("[data-testid=save-settings]").trigger("click");
    await flushPromises();
    // The code goes to Rust as typed (trimmed); Rust reads it and connects.
    expect(calls.find(([c]) => c === "pharos_set_relay")?.[1]).toEqual({ text: "pharos-relay:AEVCUKRK" });
    expect(w.get("[data-testid=me-relay]").text()).toContain("Relay: fivcukrkfivc…");
    expect(w.find("[data-testid=save-settings]").exists()).toBe(false);
  });

  it("shows your own Relay's status when Enigma holds its owner's code", async () => {
    const onion = "fivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivjcrid.onion";
    const status = {
      name: "Alice's Pi", version: "0.1.0", up_secs: 3 * 86400 + 4 * 3600 + 59, mailboxes: 2, messages: 7, message_bytes: 1536 * 1024,
      oldest_message_secs: 5 * 3600 + 12 * 60, records: 3, pairings: 1, max_mailboxes: 10000, message_ttl_days: 14,
      database_bytes: 9 * 1024 * 1024, disk_free_bytes: 20 * 1024 ** 3, disk_encrypted: false,
    };
    replies.pharos_start = { ...ME, relay: onion, relay_owner: true };
    replies.pharos_relay_status = status;
    const w = view();
    await flushPromises();
    await w.get("button[aria-label='You and your Relay']").trigger("click");
    await flushPromises();
    const rows = w.get("[data-testid=relay-status-rows]").text();
    expect(rows).toContain("Alice's Pi, version 0.1.0, up for 3 d 4 h");
    expect(rows).toContain("7 messages (1.5 MB)");
    expect(rows).toContain("The oldest has waited 5 h 12 min; one is dropped after 14 days");
    expect(rows).toContain("2 of 10000");
    expect(rows).toContain("Database 9.0 MB, 20 GB free");
    expect(w.get("[data-testid=relay-status-unencrypted]").text()).toContain("NOT encrypted");

    // "Ask again" asks again; a refusal is shown in place of the numbers.
    replies.pharos_relay_status = new Error("the Relay does not accept this owner's code");
    await w.get("[data-testid=relay-status-refresh]").trigger("click");
    await flushPromises();
    expect(calls.filter(([c]) => c === "pharos_relay_status").length).toBe(2);
    expect(w.get("[data-testid=relay-status-error]").text()).toContain("does not accept");
    expect(w.find("[data-testid=relay-status-rows]").exists()).toBe(false);
  });

  it("says how to get the status when the Relay was given by its public code", async () => {
    replies.pharos_start = { ...ME, relay: "fivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivcukrkfivjcrid.onion" };
    const w = view();
    await flushPromises();
    await w.get("button[aria-label='You and your Relay']").trigger("click");
    await flushPromises();
    expect(w.get("[data-testid=relay-status-hint]").text()).toContain("relay owner");
    expect(calls.some(([c]) => c === "pharos_relay_status")).toBe(false);
    // With no Relay there is nothing to show.
    replies.pharos_start = ME;
    const none = view();
    await flushPromises();
    await none.get("button[aria-label='You and your Relay']").trigger("click");
    expect(none.find("[data-testid=relay-status]").exists()).toBe(false);
  });

  it("keeps the dialog open with the reason when a Relay cannot be used", async () => {
    replies.pharos_set_relay = new Error("not a Relay code or a .onion address (a typo fails the address's checksum)");
    const w = view();
    await flushPromises();
    await w.get("button[aria-label='You and your Relay']").trigger("click");
    await w.get("[data-testid=relay-field] input, input[data-testid=relay-field]").setValue("typo.onion");
    await w.get("[data-testid=save-settings]").trigger("click");
    await flushPromises();
    expect(w.get("[data-testid=settings-error]").text()).toContain("checksum");
    expect(w.find("[data-testid=save-settings]").exists()).toBe(true);
  });

  it("says where a Relay code goes when it is pasted as a friend", async () => {
    replies.pharos_card = { code: "pharos-pair:MINE", text: "pharos-card:MINE" };
    const w = view();
    await flushPromises();
    await w.get("[data-testid=add-friend]").trigger("click");
    await w.get("[data-testid=paste] input, [data-testid=paste]").setValue("PHAROS-RELAY:AEVCUKRK");
    await w.get("[data-testid=use-paste]").trigger("click");
    await flushPromises();
    expect(w.get("[data-testid=pair-note]").text()).toBe(i18n.global.t("friends.relayCodeHint"));
    expect(calls.some(([c]) => c === "pharos_scan" || c === "pharos_accept" || c === "pharos_set_relay")).toBe(false);
  });

  it("sends a picture whole after showing it, and shows pictures in the conversation", async () => {
    replies.pharos_friends = [BOB];
    replies.pharos_messages = [{ id: "i1", friend: "b0", text: "", sent_ms: 0, status: "Received", image: { mime: "image/png", bytes: 3 } }];
    replies.pharos_image = { mime: "image/png", data: "iVBO" };
    replies.pharos_send_image = "i2";
    const w = view();
    await flushPromises();
    await w.get("[data-testid=friend-Bob]").trigger("click");
    await flushPromises();
    // A received picture is fetched from Rust when shown.
    expect(calls.find(([c]) => c === "pharos_image")?.[1]).toEqual({ id: "i1" });
    expect(w.get("[data-testid=friend-image]").attributes("src")).toBe("data:image/png;base64,iVBO");
    // Choosing one shows it first, with its size; Send sends it whole.
    const input = w.get("[data-testid=picture-input]");
    Object.defineProperty(input.element, "files", { value: [new File([new Uint8Array(500_000)], "shot.png", { type: "image/png" })] });
    await input.trigger("change");
    await flushPromises();
    expect(w.get("[data-testid=picture-size]").text()).toContain("1 KB · 1280×720");
    await w.get("[data-testid=send-picture]").trigger("click");
    await flushPromises();
    expect(calls.find(([c]) => c === "pharos_send_image")?.[1]).toEqual({ friend: "b0", mime: "image/webp", data: "UklGRg==" });
    expect(w.find("[data-testid=picture-preview]").exists()).toBe(false);
  });

  it("shows a start failure instead of a blank page", async () => {
    replies.pharos_start = new Error("tor bootstrap: no network");
    const w = view();
    await flushPromises();
    expect(w.get("[role=alert]").text()).toContain("no network");
  });
});
