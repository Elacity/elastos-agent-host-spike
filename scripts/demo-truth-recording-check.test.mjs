import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, truncateSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";

const checker = join(import.meta.dirname, "demo-truth-recording-check.mjs");
assert.equal(existsSync(checker), true, "The demo recording checker must exist");
const video = { codec_type: "video", width: 1280, height: 720, duration: "300.0", nb_frames: "9000" };
const audio = { codec_type: "audio" }, bytes = Buffer.from("demo 🎙️");
const sha256 = createHash("sha256").update(bytes).digest("hex");
const success = { ok: true, sha256, duration_seconds: 300, errors: [] };
const failure = message => ({ ok: false, errors: [message] });

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), "truth-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const recording = join(root, "Review: take 1 🎬.mp4"), transcript = join(root, "notes"), times = join(root, "times.json");
  const bin = join(root, "probe"), env = { ...process.env, HOME: root, XDG_DATA_HOME: root, ELASTOS_FFPROBE_BIN: bin };
  writeFileSync(recording, bytes);
  writeFileSync(transcript, `Maya Reed: ✅ ${"a".repeat(40)} ${sha256}`);
  writeFileSync(times, JSON.stringify([0, 20.5, 300]));
  function stub(body) {
    writeFileSync(bin, `#!/usr/bin/env node
const fs = require("node:fs");
require("node:assert/strict").deepEqual(process.argv.slice(2),
  ["-v","error","-print_format","json","-show_format","-show_streams",${JSON.stringify(recording)}]);
${body}`, { mode: 0o700 });
  }
  function media(streams = [video, audio], duration = "300") {
    stub(`console.log(JSON.stringify(${JSON.stringify({ streams, format: { duration } })}))`);
  }
  media();
  function run(expected, { file = recording, timestamps = times, args = [] } = {}) {
    // The probe has 5 s. Give the CLI 15 s and the test runner 60 s.
    const result = spawnSync(process.execPath, [checker, "--recording", file, "--timestamps", timestamps,
      "--transcript", transcript, ...args], { env, encoding: "utf8", timeout: 15000, killSignal: "SIGKILL" });
    assert.equal(result.stderr, "");
    assert.deepEqual(JSON.parse(result.stdout), expected);
    assert.equal(result.status, expected.ok ? 0 : 1);
  }
  return { root, recording, transcript, times, bin, env, stub, media, run };
}

test("CLI binds the digest and selects explicit, environment and managed probes", async t => {
  const { root, recording, bin, env, run } = fixture(t);
  run(success);
  env.ELASTOS_FFPROBE_BIN = join(root, "missing");
  run(success, { args: ["--ffprobe-bin", bin], timestamps: "[0,300]" });
  run(failure("Use each recording option once."), { args: ["--timestamps", "[0]"] });
  run(failure("Check the recording options and their values."), { args: ["--unknown"] });
  run(failure("Could not start ffprobe."));
  delete env.ELASTOS_FFPROBE_BIN;
  const data = process.platform === "darwin" ? join(root, "Library/Application Support") : root;
  const dir = join(data, "elastos/tools/media-tools/bin");
  mkdirSync(dir, { recursive: true });
  symlinkSync(bin, join(dir, "ffprobe"));
  run(success);
  const { checkDemoRecording } = await import("./demo-truth-recording-check.mjs");
  const check = timestamps => checkDemoRecording({ recording, ffprobeBin: bin, timestamps });
  assert.deepEqual(await check([0, 300]), success);
  assert.deepEqual(await check(undefined), failure("Supply a recording and chapter times."));
  assert.deepEqual(await check("[".padEnd(1048577)), failure("Keep chapter times within 1 MiB."));
  const note = JSON.parse("[".repeat(128) + '"Maya: ✅"' + "]".repeat(128));
  assert.deepEqual(await check([{ timestamp_seconds: 1, note }]), success);
});

test("streams and duration must describe the same usable video", t => {
  const { media, run } = fixture(t);
  const badVideo = failure("Use a video track of at least 1280 × 720 with frames and a positive duration.");
  for (const change of [{ width: 640, height: 480 }, { width: 1279 }, { height: 719 }, { duration: "0" },
    { duration: undefined }, { nb_frames: undefined }, { nb_frames: "0" }, { nb_frames: "1.1" },
    { disposition: { attached_pic: 1 } }, { width: "1280" }, { height: 720.1 }]) {
    media([{ ...video, ...change }, audio]);
    run(badVideo);
  }
  media([audio]); run(badVideo);
  media([video]); run(failure("The recording needs an audio track."));
  media([video, { ...audio, duration: "0" }]); run(failure("The recording needs an audio track."));
  media([video, { ...audio, nb_frames: "0" }]); run(failure("The recording needs an audio track."));
  media([{ ...video, width: 640 }, video, audio]); run(success);
  for (const duration of ["0", "NaN", "300s", true]) {
    media(undefined, duration); run(failure("The recording duration is invalid."));
  }
  media([{ ...video, duration: "299" }, audio]);
  run(failure("The video is shorter than the minimum duration."));
  media(undefined, 299);
  run(failure("The video is shorter than the minimum duration."));
  run({ ...success, duration_seconds: 299 }, { timestamps: "[0,299]", args: ["--min-duration-seconds", "299"] });
  for (const value of ["0", "NaN", "Infinity", "0x10"])
    run(failure("Set a positive minimum duration in seconds."), { args: ["--min-duration-seconds", value] });
});

test("timestamps need finite seconds in chapter order within the video", t => {
  const { run, times, media } = fixture(t);
  for (const timestamps of ["[]", "[null]", "[1e999]", '["1"]', "[0,-1]", "[1,1]", "[3,2]", "[300.01]"])
    run(failure("Give increasing chapter times in seconds within the video."), { timestamps });
  media(undefined, 400);
  run(failure("Give increasing chapter times in seconds within the video."), { timestamps: "[301]" });
  writeFileSync(times, "[broken");
  run(failure("Use valid JSON for chapter times."));
  run(failure("Choose a readable UTF-8 chapter times file."), { timestamps: times + ".absent" });
});

test("recording must be a stable, nonempty regular file", t => {
  const { run, recording, root, stub } = fixture(t);
  const link = join(root, "link");
  symlinkSync(recording, link);
  for (const file of [link, root, join(root, "missing")])
    run(failure("Choose a regular recording file without a symbolic link."), { file });
  stub('fs.appendFileSync(process.argv.at(-1), "!")');
  run(failure("The recording changed during inspection."));
  truncateSync(recording, 0);
  run(failure("The recording is empty."));
});

test("redaction covers the path, chapter keys, values and transcript without echoing them", async t => {
  const { run, transcript } = fixture(t);
  const { reviewTextIsRedacted } = await import("./demo-truth-recording-check.mjs");
  for (const leak of ["home_token", "connect_ticket", "relay_ipc", "adapter_ipc", "runtime_stream_path",
    "person:local", "BEGIN PRIVATE KEY", "Authorization:", "Set-Cookie:", "/Users/alice/secret", "/home/me",
    "ticket:abc", "did:key", "profile-af", "browser-vm/profiles", ".ext4", "Cookie:", "HoMeTokens",
    "connectTickets?", "#relayIpc", "adapterIPC", "runtimeStreamPaths", "/USERS//a", "/HoMe/./a", "/home/../a"]) {
    assert.equal(reviewTextIsRedacted(leak), false, leak);
    assert.equal(reviewTextIsRedacted(leak.toUpperCase()), false, leak);
  }
  assert.equal(reviewTextIsRedacted("Review: [::1] 🎙 /homework/ // ./ ../ ? #"), true);
  run(failure("Remove private details from the recording path."), { file: "/Users/alice/demo.mp4" });
  for (const timestamps of ['[{"homeToken":1}]', '[{"note":"\\u002fUsers/alice"}]',
    '[{"timestamp_seconds":0,"note":"BEGIN\\tPRIVATE KEY"}]', '[{"timestamp_seconds":0,"note":"\\/home\\/me"}]'])
    run(failure("Remove private details from chapter times."), { timestamps });
  for (const leak of ["home_token", "/Users/alice/secret"]) {
    writeFileSync(transcript, leak);
    run(failure("Remove private details from the transcript."));
  }
});

test("input and probe limits fail closed", t => {
  const { run, stub, transcript, times } = fixture(t);
  for (const [file, label] of [[times, "chapter times"], [transcript, "transcript"]]) {
    writeFileSync(file, "[0]".padEnd(1024 * 1024));
    run(success);
    truncateSync(file, 1024 * 1024 + 1);
    run(failure(`Keep the ${label} file within 1 MiB.`));
    writeFileSync(file, "[0]");
  }
  writeFileSync(transcript, Buffer.from([255]));
  run(failure("Choose a readable UTF-8 transcript file."));
  writeFileSync(transcript, "ok");
  stub('console.log("{")'); run(failure("ffprobe returned invalid JSON."));
  stub('console.error("private")'); run(failure("ffprobe could not inspect the recording."));
  stub("process.exitCode = 1"); run(failure("ffprobe could not inspect the recording."));
  stub('process.stdout.write(" ".repeat(1048577))'); run(failure("ffprobe output exceeds 1 MiB."));
  // A surviving grandchild would keep the output pipe open and write the marker.
  const marker = transcript + ".survived";
  const timer = `setTimeout(() => require("node:fs").writeFileSync(${JSON.stringify(marker)}, "alive"), 5100)`;
  stub(`require("node:child_process").spawn(process.execPath, ["-e", ${JSON.stringify(timer)}], { stdio: "inherit" })`);
  run(failure("ffprobe exceeded 5 seconds."));
  assert.equal(existsSync(marker), false);
});
