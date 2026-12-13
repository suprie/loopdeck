import test from "node:test";
import assert from "node:assert/strict";
import { openFolderLabel } from "../../src/lib/platformCopy.ts";

test("label the folder action for macOS, Windows, and Linux WebViews", () => {
  const mac = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15";
  const windows = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
  const linux = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15";

  assert.equal(openFolderLabel(mac), "Open in Finder");
  assert.equal(openFolderLabel(windows), "Open in File Explorer");
  assert.equal(openFolderLabel(linux), "Open folder");
});

test("use a generic folder action label without a known platform", () => {
  assert.equal(openFolderLabel("Mozilla/5.0"), "Open folder");
  assert.equal(openFolderLabel(), "Open folder");
});
