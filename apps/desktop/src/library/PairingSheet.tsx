import { createEffect, createSignal, Show } from "solid-js";
import type { PairingSheet as Sheet } from "../bindings";

export interface PairingSheetProps {
  /** Open while defined. `null` means the server could not start. */
  sheet: Sheet | null | undefined;
  /** Set once a phone finishes pairing. */
  pairedName?: string;
  /** Why the sheet can't show a code. */
  error?: string;
  onNewCode: () => void;
  onClose: () => void;
}

function remaining(expiresAt: number, now: number): string {
  const seconds = Math.max(0, Math.ceil((expiresAt - now) / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** E8.S3: shows the pairing QR code with a countdown until a phone pairs. */
export function PairingSheet(props: PairingSheetProps) {
  let dialog: HTMLDialogElement | undefined;
  const [now, setNow] = createSignal(Date.now());

  createEffect(
    () => props.sheet !== undefined,
    (open) => {
      if (!dialog) return;
      // Fall back to the attribute where <dialog> isn't fully supported (jsdom in tests).
      if (open && !dialog.open) {
        if (typeof dialog.showModal === "function") dialog.showModal();
        else dialog.setAttribute("open", "");
      }
      if (!open && dialog.open) {
        if (typeof dialog.close === "function") dialog.close();
        else dialog.removeAttribute("open");
      }
    },
  );

  createEffect(
    () => (props.pairedName ? undefined : props.sheet?.expires_at),
    (expiresAt) => {
      if (!expiresAt) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 1000);
      return () => clearInterval(timer);
    },
  );

  const expired = () => {
    const sheet = props.sheet;
    return !!sheet && now() >= sheet.expires_at;
  };

  return (
    <dialog
      class="pair-phone"
      aria-labelledby="pair-phone-heading"
      ref={(element) => {
        dialog = element;
      }}
      onCancel={(event) => {
        event.preventDefault();
        props.onClose();
      }}
    >
      <h2 id="pair-phone-heading">Pair a Phone</h2>
      <Show
        when={props.pairedName}
        fallback={
          <Show
            when={props.sheet}
            fallback={
              // `null` means the server couldn't start; `undefined` means the sheet is closed.
              <Show when={props.sheet === null}>
                <p role="alert">{props.error ?? "Wi-Fi sync could not start."}</p>
              </Show>
            }
          >
            {(sheet) => (
              <>
                <p>
                  On your phone, open MyTunes Pod, choose <strong>Pair with Computer</strong>, and
                  scan this QR code.
                </p>
                <Show
                  when={!expired()}
                  fallback={
                    <p class="pair-expired" role="alert">
                      This code expired.
                    </p>
                  }
                >
                  <img
                    class="pair-code"
                    src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(sheet().qr_svg)}`}
                    alt={`Pairing QR code for ${sheet().server_name}`}
                  />
                  <p class="pair-countdown" aria-live="polite">
                    Code expires in {remaining(sheet().expires_at, now())}
                  </p>
                </Show>
                <p class="pair-hosts">
                  <Show
                    when={sheet().hosts.length > 0}
                    fallback="This computer has no network address. Connect it to Wi-Fi or Ethernet."
                  >
                    Your phone must be on the same network as {sheet().server_name} (
                    {sheet().hosts.join(", ")}).
                  </Show>
                </p>
              </>
            )}
          </Show>
        }
      >
        {(name) => <p role="status">Paired with {name()}.</p>}
      </Show>
      <form
        method="dialog"
        onSubmit={(event) => {
          event.preventDefault();
        }}
      >
        <Show when={!props.pairedName && props.sheet}>
          <button type="button" onClick={() => props.onNewCode()}>
            New Code
          </button>
        </Show>
        <button type="button" autofocus onClick={() => props.onClose()}>
          {props.pairedName ? "Done" : "Cancel"}
        </button>
      </form>
    </dialog>
  );
}
