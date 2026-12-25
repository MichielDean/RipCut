import "@testing-library/jest-dom/vitest";
import { beforeEach, vi } from "vitest";

// Hoisted mocks for every Tauri API module the frontend touches. Each test
// drives behavior through these via vi.mocked(invoke) etc.
const { invokeMock, listenMock, convertFileSrcMock, windowMock } = vi.hoisted(
  () => ({
    invokeMock: vi.fn(),
    listenMock: vi.fn(),
    convertFileSrcMock: vi.fn(),
    windowMock: {
      setSize: vi.fn().mockResolvedValue(undefined),
      scaleFactor: vi.fn().mockResolvedValue(1),
      onResized: vi.fn().mockResolvedValue(() => {}),
    },
  }),
);

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  convertFileSrc: convertFileSrcMock,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => windowMock,
  LogicalSize: class {
    width: number;
    height: number;
    constructor(width: number, height: number) {
      this.width = width;
      this.height = height;
    }
  },
}));

// exported so tests can assert against the fake window methods
export { windowMock };

// label is "main" for the bezel, "settings", or "pill";
// tests switch it with setWebviewLabel().
// label is "main" for the bezel, "settings", or "pill";
let webviewLabel = "main";
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({
    label: webviewLabel,
    // the pill's drag path needs these; the settled position is what the
    // remember_position contract test asserts against
    startDragging: () => Promise.resolve(),
    outerPosition: () => Promise.resolve({ x: 100, y: 200 }),
  }),
}));

export function setWebviewLabel(label: string) {
  webviewLabel = label;
}

beforeEach(() => {
  invokeMock.mockReset();
  // Safe default: resolve undefined so fire-and-forget invokes never throw;
  // individual tests override with mockResolvedValueOnce chains.
  invokeMock.mockResolvedValue(undefined);
  listenMock.mockReset().mockResolvedValue(() => {});
  convertFileSrcMock.mockReset().mockImplementation((path: string) => path);
  windowMock.setSize.mockReset().mockResolvedValue(undefined);
  windowMock.scaleFactor.mockReset().mockResolvedValue(1);
  windowMock.onResized.mockReset().mockResolvedValue(() => {});
  webviewLabel = "main";
});
