import { cleanup, render, screen } from "@solidjs/testing-library";
import { createSignal, onCleanup } from "solid-js";
import { afterEach, expect, test, vi } from "vitest";
import { LibraryWindow } from "./LibraryWindow";

afterEach(cleanup);

test("an alternate pane mounts only once and releases its resources when closed", async () => {
  const [show, setShow] = createSignal(true);
  const release = vi.fn();
  const mount = vi.fn();
  const Pane = () => {
    mount();
    onCleanup(release);
    return <p>Alternate pane</p>;
  };
  render(() => (
    <LibraryWindow
      content={() => (show() ? <Pane /> : undefined)}
      activeSource="Now playing"
      sources={[]}
      tracks={[]}
      facets={[]}
      summary="No tracks"
      selectedId=""
      onSelect={() => {}}
      playing={false}
      position={0}
      volume={60}
      showArtwork={false}
      showBrowser={false}
      theme="dark"
      onTheme={() => {}}
      onToggleArtwork={() => {}}
      onToggleBrowser={() => {}}
    />
  ));
  expect(await screen.findByText("Alternate pane")).toBeTruthy();
  expect(screen.getByRole("main").getAttribute("aria-label")).toBe("Now playing");
  expect(mount).toHaveBeenCalledTimes(1);
  setShow(false);
  expect(await screen.findByRole("main", { name: "Music library" })).toBeTruthy();
  expect(release).toHaveBeenCalledTimes(1);
  expect(screen.queryByText("Alternate pane")).toBeNull();
});
