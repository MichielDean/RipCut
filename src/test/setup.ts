import "@testing-library/jest-dom/vitest";
import { beforeEach, vi } from "vitest";

// Hoisted mocks for every Tauri API module the frontend touches. Each test
// drives behavior through these via vi.mocked(invoke) etc.
const { invokeMock, listenMock, convertFileSrcMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
  listenMock: vi.fn(),
  convertFileSrcMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
  convertFileSrc: convertFileSrcMock,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

// label is "main" for the bezel and "settings" for the settings window;
// tests switch it with setWebviewLabel().
let webviewLabel = "main";
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({ label: webviewLabel }),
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
  webviewLabel = "main";
});
