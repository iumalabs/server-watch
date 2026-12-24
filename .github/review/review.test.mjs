import assert from "node:assert/strict";
import { test } from "node:test";
import { AGENTS, buildReview, commentableLines, pickAgent } from "./review.mjs";

const DIFF = `diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn main() {
 one
-two
+++ two
+three
 four
@@ -30 +31 @@
-old
+new
\\ No newline at end of file
diff --git a/gone.rs b/gone.rs
--- a/gone.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-x
-y
`;

test("finds the lines that accept a comment", () => {
  const files = commentableLines(DIFF);
  assert.deepEqual([...files.keys()], ["src/a.rs"]);
  assert.deepEqual([...files.get("src/a.rs")], [10, 11, 12, 13, 31]);
});

test("puts findings outside the diff into the summary", () => {
  const finding = (path, line) => ({ path, line, title: "T", body: "B" });
  const reply = { findings: [finding("src/a.rs", 12), finding("src/a.rs", 20), finding("b.rs", 1)], unchecked: "UI" };
  const review = buildReview(reply, DIFF, "claude", "abc");
  assert.deepEqual(review.comments, [{ path: "src/a.rs", line: 12, side: "RIGHT", body: "**T**\n\nB" }]);
  assert.equal(review.event, "COMMENT");
  assert.equal(review.commit_id, "abc");
  assert.match(review.body, /^Found 3 problems\. Reviewed by claude\./);
  assert.match(review.body, /`src\/a\.rs:20`/);
  assert.match(review.body, /`b\.rs:1`/);
  assert.match(review.body, /Not checked: UI/);
});

test("says when there are no problems", () => {
  const review = buildReview({ findings: [], unchecked: "" }, DIFF, "codex", "abc");
  assert.equal(review.body, "No problems found. Reviewed by codex.");
  assert.deepEqual(review.comments, []);
});

test("rejects an unknown agent", () => {
  assert.equal(pickAgent("codex"), AGENTS.codex);
  assert.throws(() => pickAgent("toString"), /unknown agent/);
});

test("does not take a failed Claude run for an empty review", () => {
  assert.throws(() => AGENTS.claude.result('{"is_error":true,"subtype":"success","result":"limit reached"}'), /limit reached/);
});
