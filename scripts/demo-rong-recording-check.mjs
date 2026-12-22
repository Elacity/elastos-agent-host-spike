#!/usr/bin/env node
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { parseArgs } from "node:util";

const limit = 1024 * 1024, decoder = new TextDecoder("utf-8", { fatal: true });
class Refusal extends Error {}
function refuse(message) { throw new Refusal(message); }
const failure = message => ({ ok: false, errors: [message] });

// For the review gate. Cover the private fields from reviewArtifactTextIsRedacted
// and safePublicText, including camelCase keys and JSON-escaped paths in notes.
export function reviewTextIsRedacted(text) {
  const plain = text.replace(/\\u([\da-f]{4})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)))
    .replaceAll("\\/", "/").replace(/\\[nrt]/g, " ");
  return !/home[_-]?token|connect[_-]?ticket|relay[_-]?ipc|adapter[_-]?ipc|runtime[_-]?stream[_-]?path|ticket:[^\s,}]+/i.test(plain)
    && !/person:local|did:key|profile-[a-f0-9]|browser-vm\/profiles|\.ext4|authorization|cookie|begin\s+(?:\w+\s+)?private\s+key/i.test(plain)
    && !/\/(?:users|home)\//i.test(plain);
}

function readText(path, kind) {
  const message = `Choose a readable UTF-8 ${kind} file.`;
  let fd;
  try {
    fd = fs.openSync(path, fs.constants.O_RDONLY | fs.constants.O_NONBLOCK);
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) refuse(message);
    if (stat.size > limit) refuse(`Keep the ${kind} file within 1 MiB.`);
    const buf = Buffer.alloc(stat.size + 1);
    if (fs.readSync(fd, buf) !== stat.size) refuse(message);
    return decoder.decode(buf.subarray(0, stat.size));
  } catch (error) {
    if (error instanceof Refusal) throw error;
    refuse(message);
  } finally { if (fd !== undefined) fs.closeSync(fd); }
}

// CLI accepts inline JSON or a JSON file. The gate can pass an ordered array directly.
function chapterTimes(input) {
  let text = typeof input === "string" ? input : JSON.stringify(input);
  if (typeof input === "string" && !/^\s*[\[{]/.test(text)) text = readText(input, "chapter times");
  if (Buffer.byteLength(text) > limit) refuse("Keep chapter times within 1 MiB.");
  if (!reviewTextIsRedacted(text)) refuse("Remove private details from chapter times.");
  let rows;
  try { rows = JSON.parse(text); } catch { refuse("Use valid JSON for chapter times."); }
  return Array.isArray(rows) ? rows.map(row => row?.timestamp_seconds ?? row) : [];
}

function managedProbe() {
  const base = process.platform === "darwin" ? join(homedir(), "Library/Application Support")
    : process.env.XDG_DATA_HOME || join(homedir(), ".local/share");
  return join(base, "elastos/tools/media-tools/bin/ffprobe");
}

function probe(bin, path) {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, ["-v", "error", "-print_format", "json", "-show_format", "-show_streams", path],
      { detached: true, stdio: ["ignore", "pipe", "pipe"] });
    let problem, size = 0;
    const output = Buffer.alloc(limit);
    function stop(message) {
      if (problem) return;
      problem = message;
      try { process.kill(-child.pid, "SIGKILL"); } catch { child.kill("SIGKILL"); }
    }
    const timer = setTimeout(() => stop("ffprobe exceeded 5 seconds."), 5000);
    const failed = "ffprobe could not inspect the recording.";
    child.on("error", () => { problem = "Could not start ffprobe."; });
    child.stdout.on("error", () => stop(failed));
    child.stderr.on("error", () => stop(failed));
    child.stderr.on("data", () => stop(failed)); // -v error. Keep all diagnostics private.
    child.stdout.on("data", chunk => {
      if (size + chunk.length > limit) stop("ffprobe output exceeds 1 MiB.");
      else size += chunk.copy(output, size);
    });
    child.on("close", code => {
      clearTimeout(timer);
      if (problem || code !== 0) reject(new Refusal(problem || failed));
      else resolve(output.subarray(0, size));
    });
  });
}

function positiveNumber(value) {
  if (typeof value === "string" && /^\d+(?:\.\d+)?$/.test(value)) value = Number(value);
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function durationOf(output) {
  let info;
  try { info = JSON.parse(decoder.decode(output)); } catch { refuse("ffprobe returned invalid JSON."); }
  const duration = positiveNumber(info?.format?.duration);
  if (!duration) refuse("The recording duration is invalid.");
  const streams = Array.isArray(info.streams) ? info.streams : [];
  let best = 0;
  for (const track of streams) {
    if (track?.codec_type !== "video" || track.disposition?.attached_pic) continue;
    const frames = positiveNumber(track.nb_frames);
    if (Number.isSafeInteger(track.width) && track.width >= 1280 && Number.isSafeInteger(track.height) &&
        track.height >= 720 && frames > 0 && Number.isSafeInteger(frames))
      best = Math.max(best, positiveNumber(track.duration));
  }
  if (!best) refuse("Use a video track of at least 1280 × 720 with frames and a positive duration.");
  if (!streams.some(track => track?.codec_type === "audio" && (track.duration === undefined || positiveNumber(track.duration))
    && (track.nb_frames === undefined || positiveNumber(track.nb_frames))))
    refuse("The recording needs an audio track.");
  return Math.min(best, duration);
}

async function inspect(recording, bin, times, minimum) {
  if (!reviewTextIsRedacted(recording)) refuse("Remove private details from the recording path.");
  const path = isAbsolute(recording) ? recording : `./${recording}`;
  const invalid = "Choose a regular recording file without a symbolic link.";
  const before = fs.lstatSync(path, { bigint: true, throwIfNoEntry: false });
  if (!before?.isFile()) refuse(invalid);
  if (!before.size) refuse("The recording is empty.");
  function unchanged(stat) {
    if (["dev", "ino", "size", "ctimeNs", "mtimeNs"].some(key => stat?.[key] !== before[key]))
      refuse("The recording changed during inspection.");
  }
  const output = await probe(bin, path);
  unchanged(fs.lstatSync(path, { bigint: true, throwIfNoEntry: false }));
  const duration = durationOf(output);
  if (duration < minimum) refuse("The video is shorter than the minimum duration.");
  if (!times.length || times.some((time, i) => !Number.isFinite(time) || time < 0 ||
      time > duration || (i > 0 && time <= times[i - 1])))
    refuse("Give increasing chapter times in seconds within the video.");
  const hash = createHash("sha256");
  // Read only the initial length, one 64 KiB block at a time, even if the file grows.
  const stream = fs.createReadStream(path, { end: Number(before.size - 1n),
    flags: fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK });
  for await (const chunk of stream) hash.update(chunk);
  unchanged(fs.lstatSync(path, { bigint: true, throwIfNoEntry: false }));
  if (BigInt(stream.bytesRead) !== before.size) refuse("The recording changed during inspection.");
  return { sha256: hash.digest("hex"), duration_seconds: duration };
}

export async function checkDemoRecording({ recording, timestamps, transcript, minDurationSeconds = 300,
  ffprobeBin = process.env.ELASTOS_FFPROBE_BIN || managedProbe() }) {
  try {
    if (!recording || timestamps === undefined) refuse("Supply a recording and chapter times.");
    const minimum = positiveNumber(minDurationSeconds);
    if (!minimum) refuse("Set a positive minimum duration in seconds.");
    const times = chapterTimes(timestamps);
    if (transcript !== undefined && !reviewTextIsRedacted(readText(transcript, "transcript")))
      refuse("Remove private details from the transcript.");
    const result = await inspect(recording, ffprobeBin, times, minimum);
    return { ok: true, ...result, errors: [] };
  } catch (error) {
    return failure(error instanceof Refusal ? error.message : "Could not read the recording.");
  }
}

if (process.argv[1] && fs.existsSync(process.argv[1]) && fs.realpathSync(process.argv[1]) === import.meta.filename) {
  let result;
  try {
    const options = Object.fromEntries(["recording", "timestamps", "transcript", "min-duration-seconds", "ffprobe-bin"]
      .map(name => [name, { type: "string" }]));
    const { values, tokens } = parseArgs({ options, tokens: true });
    if (tokens.length !== Object.keys(values).length) refuse("Use each recording option once.");
    result = await checkDemoRecording({ recording: values.recording, timestamps: values.timestamps,
      transcript: values.transcript, minDurationSeconds: values["min-duration-seconds"], ffprobeBin: values["ffprobe-bin"] });
  } catch (error) { result = failure(error instanceof Refusal ? error.message : "Check the recording options and their values."); }
  console.log(JSON.stringify(result));
  process.exitCode = result.ok ? 0 : 1;
}
