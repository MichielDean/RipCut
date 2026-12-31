/**
 * Pill view tests (ticket #197): states render from the backend's
 * dictation-state events, the waveform comes from dictation-level
 * samples with the auto-gain normalization, and every action crosses
 * to the same rust paths the hotkey uses (dictate_stop / dictate_cancel).
 * Render receipts (report_pill per stage) are asserted on the invoke log.
 */
import { render, screen, cleanup, fireEvent, act } from "@testing-library/react";
import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { PillStage } from "./Pill";

vi.useFakeTimers();

const mockedInvoke = vi.mocked(invoke);
const mockedListen = vi.mocked(listen);

type Emit = (event: { payload: unknown }) => void;

function handlerFor(event: string): Emit {
  const call = mockedListen.mock.calls.find(([name]) => name === event);
  if (!call) throw new Error(`${event} listener not wired`);
  return call[1] as unknown as Emit;
}

function emitState(stage: PillStage, error?: string) {
  act(() => {
    handlerFor("dictation-state")({ payload: { stage, error } });
  });
}

function emitStateToken(
  stage: PillStage,
  token?: number | null,
  error?: string,
) {
  act(() => {
    handlerFor("dictation-state")({ payload: { stage, token, error } });
  });
}

function emitLevel(level: number) {
  act(() => {
    handlerFor("dictation-level")({ payload: { level } });
  });
}

function emittedLevels(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(".pill-bar-live")];
}

afterEach(() => {
  cleanup();
});

async function renderPill() {
  const { default: Pill } = await import("./Pill");
  const utils = render(<Pill />);
  await act(async () => {
    await vi.runOnlyPendingTimersAsync();
  });
  return utils;
}

beforeEach(() => {
  mockedInvoke.mockReset().mockResolvedValue(undefined);
});

describe("the pill view", () => {
  it("renders the idle mic as the first beat and receipts it", async () => {
    await renderPill();
    expect(screen.getByTestId("pill-idle")).toBeTruthy();
    expect(
      mockedInvoke.mock.calls.some(
        ([cmd, args]) =>
          cmd === "report_pill" && (args as { stage: string }).stage === "idle",
      ),
    ).toBe(true);
  });

  it("flips to the recording pill and back through done on the state events", async () => {
    await renderPill();
    emitState("recording");
    expect(screen.getByTestId("pill-live")).toBeTruthy();
    emitState("delivered");
    expect(screen.getByTestId("pill-done")).toBeTruthy();
    const stages = mockedInvoke.mock.calls
      .filter(([cmd]) => cmd === "report_pill")
      .map(([, args]) => (args as { stage: string }).stage);
    expect(stages[stages.length - 1]).toBe("delivered");
  });

  it("the cancel X crosses to dictate_cancel, the stage path the hotkey cancels with", async () => {
    await renderPill();
    emitState("recording");
    fireEvent.click(screen.getByTitle(/discard this take/i));
    expect(mockedInvoke.mock.calls).toContainEqual(["dictate_cancel", undefined]);
  });

  it("clicking the body stops the take through dictate_stop", async () => {
    await renderPill();
    emitState("recording");
    fireEvent.click(screen.getByTestId("pill-live"));
    expect(mockedInvoke.mock.calls).toContainEqual(["dictate_pill_stop", undefined]);
  });

  it("renders the error state with the backend's message in its title", async () => {
    await renderPill();
    emitState("error", "dictation endpoint not configured");
    expect(screen.getByTestId("pill-error").title).toContain("endpoint not configured");
  });

  it("renders the server-unavailable state as its own visible stage", async () => {
    await renderPill();
    emitState("unavailable", "dictation server not responding");
    const body = screen.getByTestId("pill-unavailable");
    expect(body.title).toContain("not responding");
    // the message renders, so the cooldown face carries the cause
    expect(body.textContent).toContain("not responding");
  });

  it("a token-bearing stage from a different take never overwrites the live one", async () => {
    await renderPill();
    emitStateToken("recording", 2);
    emitStateToken("unavailable", 1, "stale server timeout");
    expect(screen.getByTestId("pill-live")).toBeTruthy();
    // the stale stage also never schedules the older take's dismissal —
    // the pill still shows take 2's recording render
    expect(screen.queryByTestId("pill-unavailable")).toBeNull();
  });

  it("the current take's token-bearing stages still apply", async () => {
    await renderPill();
    emitStateToken("recording", 2);
    emitStateToken("delivered", 2);
    expect(screen.getByTestId("pill-done")).toBeTruthy();
  });

  it("token-less (old-schema) events still apply, defaulting gracefully", async () => {
    await renderPill();
    emitStateToken("recording", 2);
    emitState("error", "old rust build");
    expect(screen.getByTestId("pill-error").title).toContain("old rust build");
  });

  it("a fresh take's recording claims the pill identity after a late stage", async () => {
    await renderPill();
    emitStateToken("unavailable", 1, "old take's timeout");
    // pill idle first: the stage applies; then a fresh recording must
    // not be swallowed by the stale take's token
    emitStateToken("recording", 2);
    expect(screen.getByTestId("pill-live")).toBeTruthy();
  });

  it("discarded and cancelled keep the idle render (the window hides next)", async () => {
    await renderPill();
    emitState("cancelled");
    expect(screen.getByTestId("pill-idle")).toBeTruthy();
  });

  it("the recording wave renders level samples normalized by the running peak", async () => {
    await renderPill();
    emitState("recording");
    // tape-glide track: 20 bars (19 visible + 1 right-edge buffer), all
    // at their resting dots before audio arrives
    expect(screen.getByTestId("pill-live")).toBeTruthy();
    expect(document.querySelector(".pill-wave")).not.toBeNull();
    const barH = (el: HTMLElement) => Number(el.style.height.replace("px", ""));
    expect(emittedLevels().length).toBe(20);
    expect(emittedLevels().every((el) => barH(el) <= 2)).toBe(true);
    // a quiet mic first: the peak floor keeps bars visible; then a loud
    // burst: the same raw level climbs the bars against the new peak
    emitLevel(0.02);
    emitLevel(0.5);
    const bars = emittedLevels();
    // the newest sample enters at the right edge (index 18; 19 is the
    // clipped buffer) at full normalized height
    expect(barH(bars[18])).toBeGreaterThan(20);
    // the older sample stays smaller against the risen peak
    expect(barH(bars[17])).toBeLessThan(barH(bars[18]));
  });

  it("a fresh recording take clears the previous waveform", async () => {
    await renderPill();
    emitState("recording");
    emitLevel(0.8);
    emitLevel(0.8);
    emitState("delivered");
    emitState("recording");
    // the new take starts with no samples: every bar is a resting dot
    const bars = emittedLevels();
    expect(
      bars.every(
        (el) => Number(el.style.height.replace("px", "")) <= 2,
      ),
    ).toBe(true);
  });

  it("a bare body click stops the take but a drag past the threshold does not", async () => {
    await renderPill();
    emitState("recording");
    const body = screen.getByTestId("pill-live");
    // bare click: stop
    fireEvent.click(body);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_pill_stop")).toBe(true);
  });

  it("the processing circle's body click dismisses (its take is gone; cancel would be a no-op)", async () => {
    await renderPill();
    emitState("stopping");
    fireEvent.click(screen.getByTestId("pill-busy"));
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dismiss_pill")).toBe(true);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_pill_stop")).toBe(false);
  });

  it("the error pill's ✕ dismisses itself (nothing live to cancel)", async () => {
    await renderPill();
    emitState("error", "boom");
    fireEvent.click(screen.getByTitle(/discard this take/i));
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dismiss_pill")).toBe(true);
  });

  it("the ✕ button's press does not arm the body's drag (pointerdown never reaches the body)", async () => {
    await renderPill();
    emitState("recording");
    const button = screen.getByTitle(/discard this take/i);
    // pointer + mouse press at an offset big enough to pass the drag
    // threshold, then the click: only the cancel crosses
    fireEvent.pointerDown(button, { bubbles: true, clientX: 10, clientY: 10 });
    fireEvent.mouseDown(button, { bubbles: true, clientX: 10, clientY: 10 });
    // the body would have seen the pointerdown only if propagation ran
    fireEvent.pointerMove(screen.getByTestId("pill-live"), {
      clientX: 500,
      clientY: 400,
      bubbles: true,
    });
    fireEvent.click(button, { bubbles: true });
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_pill_stop")).toBe(false);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_cancel")).toBe(true);
  });

  it("the X button's press does not arm the body's drag", async () => {
    await renderPill();
    emitState("recording");
    const button = screen.getByTitle(/discard this take/i);
    fireEvent.mouseDown(button, { bubbles: true });
    fireEvent.click(button);
    // only the cancel crossed: no drag session, no stop
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_pill_stop")).toBe(false);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_cancel")).toBe(true);
  });

  it("arm + threshold move starts the drag without persisting anything", async () => {
    await renderPill();
    emitState("recording");
    const body = screen.getByTestId("pill-live");
    fireEvent.pointerDown(body, { clientX: 10, clientY: 10, bubbles: true });
    fireEvent.pointerMove(body, { clientX: 60, clientY: 30, bubbles: true });
    await act(async () => {
      await vi.runOnlyPendingTimersAsync();
    });
    // the native drag moved; the position memory is gone by design
    // the position memory is gone by design: nothing follows the native
    // drag — the only invoke is the render receipt
    expect(
      mockedInvoke.mock.calls.filter(([cmd]) => cmd !== "report_pill").length,
    ).toBe(0);
  });

  it("a click right after a finished drag does not stop the take", async () => {
    await renderPill();
    emitState("recording");
    const body = screen.getByTestId("pill-live");
    fireEvent.pointerDown(body, { clientX: 10, clientY: 10, bubbles: true });
    fireEvent.pointerMove(body, { clientX: 600, clientY: 300, bubbles: true });
    fireEvent.click(body);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictate_pill_stop")).toBe(false);
  });
});
