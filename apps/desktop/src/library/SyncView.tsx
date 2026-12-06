import { createEffect, createMemo, createSignal, For, Match, Show, Switch } from "solid-js";
import type { PairedDevice_Serialize, SyncProgress_Deserialize } from "../bindings";
import { DeviceMusicControls } from "./DeviceMusicControls";
import "./sync-view.css";

export interface SyncViewProps {
  /** The phone selected under Devices. */
  device: PairedDevice_Serialize;
  /** The running (or last) sync since MyTunes opened, for any phone. */
  progress?: SyncProgress_Deserialize;
  controls?: boolean;
  online?: boolean;
  manualRevision?: number;
}

/** A copying sync that hasn't moved for this long has lost its phone. */
export const STALL_MS = 60_000;

const count = new Intl.NumberFormat("en-US");
const gb = (bytes: number) => (bytes / 1e9).toFixed(1);

function age(ms: number | null, now: number): string {
  if (ms === null) return "never";
  const minutes = Math.floor((now - ms) / 60_000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h ago` : `${Math.floor(hours / 24)}d ago`;
}

type Shown = { kind: "idle" | "running" | "stopped" | "complete" };

/**
 * The desktop side of a phone sync. It mirrors the phone's sync screen
 * (ADR-0035): the same header, statements, progress track and counts, set
 * in the same shared type tokens, so both ends read alike.
 */
export function SyncView(props: SyncViewProps) {
  const [now, setNow] = createSignal(Date.now());
  createEffect(
    () => props.device.id,
    () => {
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 5_000);
      return () => clearInterval(timer);
    },
  );

  const shown = (): Shown => {
    const progress = props.progress;
    if (!progress || progress.device_id !== props.device.id) return { kind: "idle" };
    if (progress.stage === "complete") return { kind: "complete" };
    if (progress.stage === "disconnected" || progress.stage === "stopped")
      return { kind: "stopped" };
    if (now() - progress.updated_ms > STALL_MS) return { kind: "stopped" };
    return { kind: "running" };
  };
  const running = () => shown().kind === "running";

  return (
    <section class="sync-view" aria-label={`Sync with ${props.device.name}`}>
      <div class="sync-display">
        <header class="sync-header">
          <h2 class="sync-eyebrow">{running() ? "Syncing" : "Sync"}</h2>
          <span class="sync-metadata">{props.device.name}</span>
        </header>
        <DeviceStorage device={props.device} />
        <p class="sync-device-model">Last synced {age(props.device.last_sync_at, now())}.</p>
        <Switch
          fallback={
            <Message
              title="Not syncing"
              body={`To sync from your phone, choose the Sync row in the MyTunes Pod menu on ${props.device.name}.`}
            />
          }
        >
          <Match when={shown().kind === "running" && props.progress}>
            {(progress) => <Running progress={progress()} />}
          </Match>
          <Match when={shown().kind === "complete" && props.progress}>
            {(progress) => (
              <Message
                title="Sync complete"
                body={`${count.format(progress().files_done)} songs added · ${count.format(progress().removed)} removed. ${count.format(progress().albums_done)} albums ready to play.`}
              />
            )}
          </Match>
          <Match when={shown().kind === "stopped" && props.progress}>
            {(progress) => (
              <Message
                title="Sync stopped"
                body={[
                  progress().stage === "disconnected"
                    ? `Disconnected ${props.device.name} from this computer.`
                    : progress().stage === "stopped"
                      ? `${props.device.name} ended this sync.`
                      : `Lost the connection to ${props.device.name}.`,
                  progress().albums_done > 0
                    ? `The ${count.format(progress().albums_done)} albums copied so far are ready to play; the rest continues next time.`
                    : "Nothing was copied; the next sync starts again.",
                ].join(" ")}
              />
            )}
          </Match>
        </Switch>
        <Show when={props.controls}>
          <DeviceMusicControls
            id={props.device.id}
            name={props.device.name}
            capacity={props.device.capacity_bytes}
            online={props.online ?? false}
            running={running()}
            manualRevision={`${props.manualRevision ?? 0}:${props.device.last_sync_at ?? 0}`}
          />
        </Show>
      </div>
    </section>
  );
}

function DeviceStorage(props: { device: PairedDevice_Serialize }) {
  const storage = createMemo(() => {
    const { capacity_bytes: capacity, free_bytes: free, audio_bytes: audio } = props.device;
    if (!capacity || free == null) return;
    const used = capacity - Math.min(capacity, Math.max(0, free));
    const knownAudio = audio == null ? null : Math.min(used, Math.max(0, audio));
    return {
      capacity,
      segments: [
        ...(knownAudio == null ? [] : [{ name: "Audio", bytes: knownAudio, class: "audio" }]),
        {
          name: knownAudio == null ? "Used" : "Other",
          bytes: used - (knownAudio ?? 0),
          class: "other",
        },
        { name: "Free", bytes: capacity - used, class: "free" },
      ],
    };
  });

  return (
    <div class="sync-device-info">
      <Show when={props.device.model}>{(model) => <p class="sync-device-model">{model()}</p>}</Show>
      <Show
        when={storage()}
        fallback={
          <p class="sync-device-model">Storage will appear after the phone starts a sync.</p>
        }
      >
        {(report) => (
          <figure class="sync-capacity">
            <figcaption>{gb(report().capacity)} GB capacity · Reported at sync start</figcaption>
            <div class="sync-capacity-bar" aria-hidden="true">
              <For each={report().segments}>
                {(segment) => (
                  <span
                    class={segment.class}
                    style={{ "inline-size": `${(segment.bytes / report().capacity) * 100}%` }}
                  />
                )}
              </For>
            </div>
            {/* biome-ignore lint/a11y/noRedundantRoles: Keep list semantics in WebKit with list-style: none. */}
            <ul aria-label="Device storage" role="list">
              <For each={report().segments}>
                {(segment) => (
                  <li>
                    {segment.name} {gb(segment.bytes)} GB
                  </li>
                )}
              </For>
            </ul>
          </figure>
        )}
      </Show>
    </div>
  );
}

function Message(props: { title: string; body: string }) {
  return (
    <div class="sync-message">
      <p class="sync-title">{props.title}</p>
      <p class="sync-body">{props.body}</p>
    </div>
  );
}

function Running(props: { progress: SyncProgress_Deserialize }) {
  const p = () => props.progress;
  const fraction = () => (p().bytes_total > 0 ? Math.min(1, p().bytes_done / p().bytes_total) : 0);
  return (
    <div class="sync-progress">
      <p class="sync-title">Do not disconnect.</p>
      <div
        class="sync-track"
        role="progressbar"
        aria-label="Sync progress"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(fraction() * 100)}
      >
        <div class="sync-fill" style={{ "inline-size": `${fraction() * 100}%` }} />
      </div>
      <div class="sync-counts">
        <span>
          {p().stage === "preparing"
            ? "Preparing…"
            : `Copying ${count.format(p().files_done)} of ${count.format(p().files_total)}`}
        </span>
        <span>
          {gb(p().bytes_done)} of {gb(p().bytes_total)} GB
        </span>
      </div>
      <Show when={p().current_title}>
        {(title) => (
          <div class="sync-current">
            <p class="sync-track-title">{title()}</p>
            <Show when={p().current_artist}>
              {(artist) => <p class="sync-track-artist">{artist()}</p>}
            </Show>
          </div>
        )}
      </Show>
      <Show when={p().albums_total > 0}>
        <p class="sync-albums">
          {count.format(p().albums_done)} of {count.format(p().albums_total)} albums ready to play
        </p>
      </Show>
    </div>
  );
}
