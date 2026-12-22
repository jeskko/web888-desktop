// SPDX-License-Identifier: GPL-3.0-or-later
// The start page: the receivers the app knows, a new one by its address,
// and the TDoA page. Each opens in its own window.

import "./install.ts";
import { invoke } from "@tauri-apps/api/core";
import { signal } from "@preact/signals";
import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { initI18n, lang } from "../../server/ui/src/i18n.ts";
import { trIn } from "./texts.ts";
import { toast } from "./toast.ts";

interface Receiver {
  id: number;
  url: string;
  name: string;
  login: boolean;
}
interface Answer {
  version: string;
  sessions: number | null;
}
type Fault = { kind: "address" } | { kind: "other" } | { kind: "cert"; sha256: string; url: string; changed: boolean } | { kind: "unreachable"; why: string };

const t = (msg: string, vars?: Record<string, string | number>) => trIn(lang.value, msg, vars);

const list = signal<Receiver[]>([]);
/** Each receiver's answer, or why there is none. */
const state = signal<Record<number, Answer | Fault>>({});
const fault = signal<Fault | null>(null);

/** How often the receivers are asked how they are, while this page is
 * looked at. */
const ASK_MS = 60_000;

function words(f: Fault): string {
  if (f.kind === "address") return t("That isn't a receiver's address.");
  if (f.kind === "other") return t("Something answers there, but it isn't a web888 receiver.");
  if (f.kind === "cert") return t("Its certificate isn't trusted.");
  return t("Not reachable: {why}", { why: f.why });
}

async function ask(id: number): Promise<void> {
  const a = await invoke<Answer>("rx_status", { id }).catch((e: Fault) => e);
  state.value = { ...state.value, [id]: a };
}

async function load(): Promise<void> {
  list.value = await invoke<Receiver[]>("rx_list");
}

const open = (id: number | null, address = "", another = false) => invoke("open_window", { open: { id, address, another } });

function Add() {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const add = async (address: string, trust?: string) => {
    setBusy(true);
    fault.value = null;
    try {
      const id = await invoke<number>("rx_add", { address, trust });
      await load();
      void ask(id);
      await open(id, text);
      setText("");
    } catch (e) {
      fault.value = typeof e === "object" ? (e as Fault) : { kind: "unreachable", why: String(e) };
    } finally {
      setBusy(false);
      input.current?.focus();
    }
  };
  const f = fault.value;
  return (
    <>
      <form
        class="start-add"
        onSubmit={(e) => {
          e.preventDefault();
          if (text.trim() && !busy) void add(text);
        }}
      >
        <input
          ref={input}
          aria-label={t("The receiver's address")}
          placeholder={t("A receiver's address, e.g. rx.example.org or 192.168.1.50")}
          value={text}
          spellcheck={false}
          autocapitalize="off"
          autofocus
          onInput={(e) => setText((e.target as HTMLInputElement).value)}
        />
        <button type="submit" disabled={busy || !text.trim()}>
          {busy ? t("Looking…") : t("Open")}
        </button>
      </form>
      {f?.kind === "cert" ? (
        <div class="start-ask" role="alert">
          <p>{f.changed ? t("The certificate of {url} isn't the one you trusted before. If you didn't change it, someone may be between you and the receiver.", { url: f.url }) : t("Nobody vouches for the certificate of {url}. That is normal for a receiver on your own network, which makes its own; elsewhere, someone could be between you and the receiver.", { url: f.url })}</p>
          <p class="dim">
            SHA-256 <code>{f.sha256}</code>
          </p>
          <button onClick={() => void add(f.url, f.sha256)}>{t("Trust this certificate")}</button>{" "}
          <button onClick={() => (fault.value = null)}>{t("Cancel")}</button>
        </div>
      ) : f ? (
        <p class="start-note warn" role="alert">
          {words(f)}
        </p>
      ) : null}
    </>
  );
}

function Row({ r }: { r: Receiver }) {
  const [edit, setEdit] = useState(false);
  const s = state.value[r.id];
  const up = s && "version" in s;
  const rename = async (name: string) => {
    setEdit(false);
    if (name.trim() === r.name) return;
    await invoke("rx_rename", { id: r.id, name });
    await load();
  };
  const remove = async () => {
    if (!confirm(t("Remove {name} from the list? Its login is forgotten too.", { name: r.name }))) return;
    await invoke("rx_remove", { id: r.id });
    await load();
  };
  return (
    <li>
      <span class={`dot ${up ? "up" : s ? "down" : ""}`} />
      <div class="what">
        {edit ? (
          <input
            class="name"
            aria-label={t("Name")}
            defaultValue={r.name}
            ref={(e) => e?.select()}
            onBlur={(e) => void rename((e.target as HTMLInputElement).value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") (e.target as HTMLInputElement).blur();
              if (e.key === "Escape") setEdit(false);
            }}
          />
        ) : (
          <div class="name">{r.name}</div>
        )}
        <div class="dim">{r.url}</div>
        <div class={s && !up ? "warn" : "dim"}>
          {!s ? "…" : up ? [`web888d ${s.version}`, s.sessions === null ? "" : t("listeners: {n}", { n: s.sessions }), r.login ? t("logged in") : ""].filter(Boolean).join(" · ") : words(s)}
        </div>
      </div>
      {s && "kind" in s && s.kind === "cert" && <button onClick={() => (fault.value = s)}>{t("Certificate…")}</button>}
      <button onClick={() => setEdit(true)}>{t("Rename")}</button>
      <button onClick={() => void remove()}>{t("Remove")}</button>
      <button onClick={() => void open(r.id)}>{t("Open")}</button>
    </li>
  );
}

/** A background session (src-tauri/src/bg/mod.rs), what is shown of it. */
interface Background {
  session: string;
  receiver: string;
  status: string;
  problem?: string;
  minutes_left: number;
  khz?: number;
  mode?: string;
  decoders_on: string[];
  recording?: { file: string };
}

/** What programs do in the background, which nothing else shows. */
function Sessions() {
  const [all, setAll] = useState<Background[]>([]);
  const look = () => void (document.hidden || invoke<Background[]>("bg_list").then(setAll));
  useEffect(() => {
    look();
    const timer = setInterval(look, 3000);
    return () => clearInterval(timer);
  }, []);
  if (!all.length) return null;
  return (
    <section class="start-bg">
      <h2>{t("In the background, for programs")}</h2>
      <ul class="start-list">
        {all.map((s) => (
          <li key={s.session}>
            <span class={`dot ${s.status === "receiving" ? "up" : s.status === "over" ? "" : "down"}`} />
            <div class="what">
              <div class="name">{s.receiver}</div>
              <div class="dim">
                {[s.session, s.khz === undefined ? "" : `${s.khz} kHz ${s.mode?.toUpperCase()}`, s.decoders_on.join(", "), s.recording ? t("recording") : "", s.status === "over" ? t("over") : t("{n} min left", { n: Math.ceil(s.minutes_left) })].filter(Boolean).join(" · ")}
              </div>
              {s.problem && <div class={s.status === "over" ? "dim" : "warn"}>{s.problem}</div>}
            </div>
            <button onClick={() => void invoke("bg_stop", { session: s.session }).finally(look)}>{s.status === "over" ? t("Remove") : t("Stop")}</button>
          </li>
        ))}
      </ul>
    </section>
  );
}

interface McpState {
  enabled: boolean;
  url: string;
  token: string;
  error: string;
  stay: boolean;
}

/** The endpoint for programs with a language model (src-tauri/src/mcp.rs). */
function Mcp() {
  const [m, setM] = useState<McpState | null>(null);
  useEffect(() => void invoke<McpState>("mcp_state").then(setM), []);
  if (!m) return null;
  const set = (enabled: boolean, renew = false, stay?: boolean) => void invoke<McpState>("mcp_set", { enabled, renew, stay }).then(setM);
  const copy = (text: string) => void navigator.clipboard.writeText(text).then(() => toast(t("Copied")));
  return (
    <section class="start-mcp">
      <label>
        <input type="checkbox" checked={m.enabled} onChange={(e) => set(e.currentTarget.checked)} /> {t("MCP endpoint: let AI programs on this computer use the receivers")}
      </label>
      {m.error && (
        <p class="warn" role="alert">
          {t("Not running: {why}", { why: m.error })}
        </p>
      )}
      {m.enabled && !m.error && (
        <>
          <p class="dim">{t("A program with the token can listen, tune, decode and record with your logins, in the receivers' windows or in the background. It can't reach the admin pages.")}</p>
          <p>
            <code>{m.url}</code>
          </p>
          <button onClick={() => copy(`claude mcp add --transport http web888 ${m.url} --header "Authorization: Bearer ${m.token}"`)}>{t("Copy the command for Claude Code")}</button>{" "}
          <button onClick={() => copy(m.token)}>{t("Copy the token")}</button>{" "}
          <button onClick={() => confirm(t("Make a new token? Programs with the old one are shut out.")) && set(true, true)}>{t("New token")}</button>
          <p>
            <label>
              <input type="checkbox" checked={m.stay} onChange={(e) => set(true, false, e.currentTarget.checked)} /> {t("Keep the app running when its windows are closed (starting it again shows this page)")}
            </label>
          </p>
        </>
      )}
    </section>
  );
}

function Start() {
  useEffect(() => {
    const all = () => {
      if (!document.hidden) for (const r of list.value) void ask(r.id);
    };
    void load().then(all);
    const timer = setInterval(all, ASK_MS);
    // another window's login or list may have changed
    const back = () => void load();
    window.addEventListener("focus", back);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", back);
    };
  }, []);
  return (
    <div class="start">
      <div class="start-in">
        <h1>{t("Receivers")}</h1>
        <Add />
        {list.value.length > 0 ? (
          <ul class="start-list">
            {list.value.map((r) => (
              <Row key={r.id} r={r} />
            ))}
          </ul>
        ) : (
          <p class="start-note">{t("Receivers you open are listed here.")}</p>
        )}
        <Sessions />
        <div class="start-foot">
          <span class="dim">{t("Locate a transmitter with several receivers, KiwiSDRs too:")}</span>
          <button onClick={() => void open(null)}>{t("TDoA page")}</button>
        </div>
        <Mcp />
      </div>
    </div>
  );
}

await initI18n();
render(<Start />, document.getElementById("app")!);
