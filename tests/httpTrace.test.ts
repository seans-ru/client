import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { logHttpStart, setHttpDebug } from "../src/lib/httpTrace";

describe("logHttpStart console tracing", () => {
  beforeEach(() => {
    vi.stubGlobal("window", {
      localStorage: { getItem: vi.fn(() => "1"), setItem: vi.fn(), removeItem: vi.fn() },
    });
    setHttpDebug(true);
    vi.spyOn(performance, "now").mockReturnValueOnce(100).mockReturnValue(125);
  });

  afterEach(() => {
    setHttpDebug(false);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("passes URL format specifiers as data, not as a format string", () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    const url = "https://example.test/%s/%d/%o";

    logHttpStart("GET", url)(204);

    expect(log).toHaveBeenCalledWith("[http] %s → %s (%dms)", `GET ${url}`, 204, 25);
  });

  it("keeps the error and externally controlled label in separate arguments", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const url = "https://example.test/%s";
    const error = new Error("request failed");

    logHttpStart("POST", url)(undefined, error);

    expect(warn).toHaveBeenCalledWith("[http] %s → ERROR (%dms)", `POST ${url}`, 25, error);
  });
});
