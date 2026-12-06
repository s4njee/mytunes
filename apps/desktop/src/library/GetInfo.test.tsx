import { fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { expect, test, vi } from "vitest";
import { GetInfo, type InfoRow } from "./GetInfo";

const fixture: InfoRow = {
  id: "a",
  path: "/music/one.wav",
  codec: "wav",
  size_bytes: 8000,
  bitrate_kbps: 1411,
  sample_rate_hz: 44100,
  date_added_ms: 0,
  play_count: 1,
  tags: {
    title: "One",
    artist: "Ada",
    album: null,
    album_artist: null,
    genre: null,
    composer: null,
    sort_title: null,
    sort_artist: null,
    sort_album: null,
    sort_album_artist: null,
    year: null,
    track_number: null,
    track_total: null,
    disc_number: null,
    disc_total: null,
    compilation: false,
  },
  artwork_id: null,
  rating: 0,
  track_gain_db: null,
  album_gain_db: null,
  remember_position: false,
  skip_when_shuffling: false,
};

test("Get Info shows mixed values and submits only changed fields", async () => {
  const save = vi.fn();
  render(() => (
    <GetInfo
      rows={[
        fixture,
        { ...fixture, id: "b", tags: { ...fixture.tags, title: "Two" }, remember_position: true },
      ]}
      busy={false}
      error=""
      close={() => {}}
      chooseCover={async () => undefined}
      save={save}
    />
  ));
  const sheet = within(await screen.findByRole("dialog", { name: "Get Info · 2 songs" }));
  expect(sheet.getByText("44,100 Hz")).toBeDefined();
  fireEvent.click(sheet.getByRole("tab", { name: "Info" }));
  const title = await sheet.findByRole<HTMLInputElement>("textbox", { name: "Name" });
  expect(title.placeholder).toBe("Mixed");
  expect(title.value).toBe("");
  fireEvent.input(sheet.getByRole("textbox", { name: /^Album$/ }), {
    target: { value: "Weekends" },
  });
  fireEvent.click(sheet.getByRole("tab", { name: "Options" }));
  const remember = await sheet.findByRole<HTMLSelectElement>("combobox", {
    name: "Remember position",
  });
  expect(remember.value).toBe("mixed");
  fireEvent.change(remember, { target: { value: "true" } });
  const button = sheet.getByRole<HTMLButtonElement>("button", { name: "Save" });
  await waitFor(() => expect(button.disabled).toBe(false));
  fireEvent.click(button);
  expect(save).toHaveBeenCalledWith({
    tags: { album: { kind: "set", value: "Weekends" } },
    options: { remember_position: true, skip_when_shuffling: undefined },
    cover: undefined,
  });
});
