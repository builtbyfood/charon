import { test } from "node:test";
import assert from "node:assert/strict";
import { b64utf8, chunks, describeSet, fileMeta, fmtBytes } from "./rdpfiles.ts";

test("local entries become the web client's file list", () => {
  assert.deepEqual(fileMeta({ local: "C:\\x\\a.txt", name: "a.txt", path: null, size: 5, last_modified: 9, is_dir: false }),
    { name: "a.txt", size: 5, lastModified: 9 });
  assert.deepEqual(fileMeta({ local: "C:\\x\\d", name: "d", path: "x", size: 4096, last_modified: 1, is_dir: true }),
    { name: "d", path: "x", size: 0, lastModified: 1, isDirectory: true });
});

test("chunks cover the file exactly", () => {
  assert.deepEqual(chunks(0), []);
  assert.deepEqual(chunks(10, 4), [{ start: 0, end: 4 }, { start: 4, end: 8 }, { start: 8, end: 10 }]);
});

test("sizes and summaries", () => {
  assert.equal(fmtBytes(512), "512 B");
  assert.equal(fmtBytes(1536), "1.5 KB");
  assert.equal(fmtBytes(12 * 1024 * 1024), "12 MB");
  assert.equal(describeSet([{ size: 10 }, { size: 0, isDirectory: true }, { size: 1014 }]), "2 files, 1 folder · 1.0 KB");
});

test("header-safe paths", () => {
  assert.equal(Buffer.from(b64utf8("C:\\Users\\é.txt"), "base64").toString("utf8"), "C:\\Users\\é.txt");
});
