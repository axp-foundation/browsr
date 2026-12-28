#!/usr/bin/env node
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";

const require = createRequire(import.meta.url);
const { chromium } = require(
  "/data/Projects/axp-browser/.agents/prep/bench/node_modules/playwright-core"
);

const REPO_ROOT = "/data/Projects/axp-browser-ecmar";
const SITE_COVERAGE_ROOT = "/data/Projects/axp-browser/.agents/site-coverage";
const SITES_TSV = path.join(SITE_COVERAGE_ROOT, "sites.tsv");
const SCREENSHOTS_ROOT = path.join(SITE_COVERAGE_ROOT, "screenshots");
const RESULTS_ROOT = path.join(SITE_COVERAGE_ROOT, "results");
const CHROME_CACHE_SEED = path.join(RESULTS_ROOT, "db9c841-compare.json");

const CLOCK_START_MS = 1700000000000;
const RANDOM_SEED = 424242;
const VIEWPORT = { width: 1280, height: 720 };
const LANG = "en-US";
const USER_AGENT =
  "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36";

const RESULT_RANK = {
  fail: 0,
  partial: 1,
  pass: 2,
};

const FALLBACK_SNAPSHOT = "snapshot-1";
const CHROME_SETTLE_WAIT_SCHEDULE_MS = [1000, 3000, 6000];

function printHelp() {
  console.log(`Usage: site-coverage [options]

Options:
  --only S01,S14             Run only comma-separated site IDs.
  --compare <old.json>       Compare results against an older result JSON file.
  --binary <path>            Path to axp-browser binary (default: /mnt/tmp/axp-bench/<sha>/axp-browser).
  --snapshot <name>          Snapshot name under ${SITE_COVERAGE_ROOT}/ (default: ${FALLBACK_SNAPSHOT}; falls back to ${FALLBACK_SNAPSHOT} per missing site).
  --out <path>               Output JSON path (default: ${RESULTS_ROOT}/<sha>-<timestamp>.json).
  --timeout-secs <n>         Per-page timeout in seconds (default: 20).
  --refresh-chrome           Ignore cached Chrome results and re-run Chrome for selected sites.
  --verify-chrome-cache      Capture each site twice in Chrome, reject differing captures, and update the cache.
  --check-chrome-stability   Alias for --verify-chrome-cache.
  --record-chrome-boxes      Record Chrome visible boxes once into chrome-boxes-<snapshot>-<chromeVersion>.json.
  --first-diff <site>        Print the first elements in document order that differ while their parent matches.
  --results <path>           Result JSON file to inspect with --first-diff or --sheet (default: latest in ${RESULTS_ROOT}).
  --limit <n>                Maximum diffs printed by --first-diff (default: 25).
  --sheet <out.png>          Build side-by-side Chrome vs axp-browser comparison sheet image(s) using ffmpeg.
  --help, -h                 Show this help message.
`);
}

function resolveHar(snapshotName, siteId) {
  const primary = path.join(SITE_COVERAGE_ROOT, snapshotName, `${siteId}.har`);
  if (fs.existsSync(primary)) {
    return { path: primary, snapshot: snapshotName };
  }
  if (snapshotName !== FALLBACK_SNAPSHOT) {
    const fallback = path.join(SITE_COVERAGE_ROOT, FALLBACK_SNAPSHOT, `${siteId}.har`);
    if (fs.existsSync(fallback)) {
      return { path: fallback, snapshot: FALLBACK_SNAPSHOT };
    }
  }
  return { path: primary, snapshot: null };
}

function getGitShortSha() {
  const res = spawnSync("git", ["-C", REPO_ROOT, "rev-parse", "--short", "HEAD"], {
    encoding: "utf8",
  });
  if (res.status === 0 && res.stdout.trim()) {
    return res.stdout.trim();
  }
  return "unknown";
}

function formatTimestamp(date) {
  return date.toISOString().replace(/[:.]/g, "-").replace(/Z$/, "Z");
}

function parseArgs(argv) {
  const opts = {
    only: null,
    compare: null,
    binary: null,
    snapshot: "snapshot-1",
    out: null,
    timeoutSecs: 20,
    refreshChrome: false,
    verifyChromeCache: false,
    recordChromeBoxes: false,
    firstDiff: null,
    resultsPath: null,
    limit: 25,
    sheetOut: null,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--help" || arg === "-h") {
      printHelp();
      process.exit(0);
    } else if (arg === "--only") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --only");
      opts.only = new Set(
        val
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean)
      );
    } else if (arg === "--compare") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --compare");
      opts.compare = val;
    } else if (arg === "--binary") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --binary");
      opts.binary = val;
    } else if (arg === "--snapshot") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --snapshot");
      opts.snapshot = val;
    } else if (arg === "--out") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --out");
      opts.out = val;
    } else if (arg === "--timeout-secs") {
      const val = argv[++i];
      const n = Number(val);
      if (!Number.isFinite(n) || n <= 0) {
        throw new Error(`Invalid --timeout-secs value: ${val}`);
      }
      opts.timeoutSecs = Math.ceil(n);
    } else if (arg === "--refresh-chrome") {
      opts.refreshChrome = true;
    } else if (arg === "--verify-chrome-cache" || arg === "--check-chrome-stability") {
      opts.verifyChromeCache = true;
    } else if (arg === "--record-chrome-boxes") {
      opts.recordChromeBoxes = true;
    } else if (arg === "--first-diff") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --first-diff");
      opts.firstDiff = val.trim();
    } else if (arg === "--results") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --results");
      opts.resultsPath = val;
    } else if (arg === "--limit") {
      const val = argv[++i];
      const n = Number(val);
      if (!Number.isInteger(n) || n <= 0) {
        throw new Error(`Invalid --limit value: ${val}`);
      }
      opts.limit = n;
    } else if (arg === "--sheet") {
      const val = argv[++i];
      if (!val) throw new Error("Missing value for --sheet");
      opts.sheetOut = val;
    } else {
      throw new Error(`Unknown option: ${arg}`);
    }
  }

  return opts;
}

function parseSitesTsv(tsvPath) {
  const raw = fs.readFileSync(tsvPath, "utf8");
  const lines = raw.split(/\r?\n/).filter((line) => line.trim().length > 0);
  if (lines.length === 0) return [];
  const header = lines[0].split("\t");
  const idx = (name) => header.indexOf(name);
  const idIdx = idx("id");
  const groupIdx = idx("group");
  const urlIdx = idx("url");
  const reqIdx = idx("required_text");
  const statusIdx = idx("status");

  if ([idIdx, groupIdx, urlIdx, reqIdx, statusIdx].some((i) => i < 0)) {
    throw new Error(`Unexpected sites.tsv header: ${lines[0]}`);
  }

  const rows = [];
  for (let i = 1; i < lines.length; i += 1) {
    const cols = lines[i].split("\t");
    rows.push({
      id: (cols[idIdx] ?? "").trim(),
      group: (cols[groupIdx] ?? "").trim(),
      url: (cols[urlIdx] ?? "").trim(),
      required_text: (cols[reqIdx] ?? "").trim(),
      status: (cols[statusIdx] ?? "").trim(),
    });
  }
  return rows;
}

function stripQueryAndHash(rawUrl) {
  try {
    const u = new URL(rawUrl);
    u.search = "";
    u.hash = "";
    return u.toString();
  } catch {
    return rawUrl.split("#")[0].split("?")[0];
  }
}

function loadHarIndex(harPath) {
  const raw = fs.readFileSync(harPath, "utf8");
  const har = JSON.parse(raw);
  const entries = har?.log?.entries ?? [];
  const exact = new Map();
  const base = new Map();

  for (const entry of entries) {
    const method = (entry?.request?.method || "GET").toUpperCase();
    const url = entry?.request?.url || "";
    if (!url) continue;

    const exactKey = `${method}\0${url}`;
    if (!exact.has(exactKey)) exact.set(exactKey, []);
    exact.get(exactKey).push(entry);

    const baseKey = `${method}\0${stripQueryAndHash(url)}`;
    if (!base.has(baseKey)) base.set(baseKey, []);
    base.get(baseKey).push(entry);
  }

  return { exact, base };
}

function nextEntry(bucket, cursorMap, key) {
  if (!bucket || bucket.length === 0) return null;
  const idx = cursorMap.get(key) ?? 0;
  const entry = bucket[Math.min(idx, bucket.length - 1)];
  cursorMap.set(key, idx + 1);
  return entry;
}

function buildResponseFromHarEntry(entry) {
  const response = entry?.response ?? {};
  const status = Number(response.status ?? 0);
  const rawHeaders = Array.isArray(response.headers) ? response.headers : [];
  const headers = {};
  let contentType = response?.content?.mimeType || undefined;

  for (const h of rawHeaders) {
    const name = String(h?.name ?? "").trim();
    if (!name || name.startsWith(":")) continue;
    const lower = name.toLowerCase();
    if (
      lower === "content-encoding" ||
      lower === "transfer-encoding" ||
      lower === "content-length"
    ) {
      continue;
    }
    headers[name] = String(h?.value ?? "");
    if (lower === "content-type" && h?.value) {
      contentType = String(h.value);
    }
  }

  const content = response?.content ?? {};
  const text = typeof content.text === "string" ? content.text : "";
  const encoding = String(content.encoding || "").toLowerCase();
  const body =
    status === 204 || status === 304 || (status >= 100 && status < 200)
      ? Buffer.alloc(0)
      : encoding === "base64"
        ? Buffer.from(text, "base64")
        : Buffer.from(text, "utf8");

  return {
    status,
    contentType,
    headers,
    body,
  };
}

function deterministicInitScript({ clockStartMs, randomSeed }) {
  const startPerf = performance.now();
  const OrigDate = Date;

  function currentMs() {
    return clockStartMs + (performance.now() - startPerf);
  }

  function FakeDate(...args) {
    if (!new.target) {
      return new OrigDate(currentMs()).toString();
    }
    if (args.length === 0) {
      return new OrigDate(currentMs());
    }
    return new OrigDate(...args);
  }

  FakeDate.now = () => Math.floor(currentMs());
  FakeDate.UTC = OrigDate.UTC.bind(OrigDate);
  FakeDate.parse = OrigDate.parse.bind(OrigDate);
  FakeDate.prototype = OrigDate.prototype;
  Object.setPrototypeOf(FakeDate, OrigDate);
  try {
    Object.defineProperty(FakeDate.prototype, "constructor", {
      value: FakeDate,
      writable: true,
      configurable: true,
    });
  } catch {
    // Ignore if non-configurable.
  }

  globalThis.Date = FakeDate;

  let state = BigInt(randomSeed);
  const mask64 = (1n << 64n) - 1n;
  const mult = 2685821657736338717n;
  Math.random = () => {
    let x = state;
    x ^= x >> 12n;
    x ^= (x << 25n) & mask64;
    x ^= x >> 27n;
    state = x;
    const out = (x * mult) & mask64;
    return Number(out >> 11n) / 9007199254740992;
  };
}

function findChromeExecutable() {
  const candidates = [
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
  ];
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  return undefined;
}

function getProcessTreePids(rootPid) {
  const childrenMap = new Map();
  let entries;
  try {
    entries = fs.readdirSync("/proc");
  } catch {
    return [rootPid];
  }
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      const closeParen = stat.lastIndexOf(")");
      if (closeParen === -1) continue;
      const fields = stat.slice(closeParen + 2).split(" ");
      const ppid = Number(fields[1]);
      if (!childrenMap.has(ppid)) childrenMap.set(ppid, []);
      childrenMap.get(ppid).push(pid);
    } catch {
      // Process may have exited.
    }
  }

  const result = [];
  const stack = [rootPid];
  const seen = new Set();
  while (stack.length > 0) {
    const pid = stack.pop();
    if (seen.has(pid)) continue;
    seen.add(pid);
    result.push(pid);
    const kids = childrenMap.get(pid);
    if (kids) {
      for (const k of kids) stack.push(k);
    }
  }
  return result;
}

function findChromeRootPid(parentPid) {
  const childrenMap = new Map();
  let entries;
  try {
    entries = fs.readdirSync("/proc");
  } catch {
    return null;
  }
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      const closeParen = stat.lastIndexOf(")");
      if (closeParen === -1) continue;
      const ppid = Number(stat.slice(closeParen + 2).split(" ")[1]);
      if (!childrenMap.has(ppid)) childrenMap.set(ppid, []);
      childrenMap.get(ppid).push(pid);
    } catch {
      // Process may have exited.
    }
  }

  const queue = [...(childrenMap.get(parentPid) ?? [])];
  const seen = new Set([parentPid]);
  while (queue.length > 0) {
    const pid = queue.shift();
    if (seen.has(pid)) continue;
    seen.add(pid);
    try {
      const cmdline = fs.readFileSync(`/proc/${pid}/cmdline`, "utf8");
      const argv0 = cmdline.split("\0", 1)[0] ?? "";
      if (argv0.toLowerCase().includes("chrom") && !argv0.includes("chrome_crashpad")) {
        return pid;
      }
    } catch {
      // Process may have exited.
    }
    const kids = childrenMap.get(pid);
    if (kids) {
      for (const k of kids) queue.push(k);
    }
  }
  return null;
}

function readPidPssKb(pid) {
  let rollup = null;
  try {
    rollup = fs.readFileSync(`/proc/${pid}/smaps_rollup`, "utf8");
  } catch {
    // Process may have exited, lack smaps_rollup, or deny permission.
  }
  if (rollup !== null) {
    const match = rollup.match(/^Pss:\s+(\d+)\s+kB/m);
    if (match) return Number(match[1]);
  }
  try {
    const status = fs.readFileSync(`/proc/${pid}/status`, "utf8");
    const match = status.match(/^VmRSS:\s+(\d+)\s+kB/m);
    if (match) return Number(match[1]);
  } catch {
    // Process may have exited or deny permission.
  }
  return null;
}

function sumTreePssKb(rootPid) {
  if (!Number.isInteger(rootPid) || rootPid <= 0) return null;
  const pids = getProcessTreePids(rootPid);
  let total = 0;
  let sampled = 0;
  for (const pid of pids) {
    const pssKb = readPidPssKb(pid);
    if (pssKb !== null) {
      total += pssKb;
      sampled += 1;
    }
  }
  return sampled > 0 ? total : null;
}

function kbToMib(kb) {
  return kb === null || kb === undefined ? null : Number((kb / 1024).toFixed(2));
}

function removeDirQuietly(dir) {
  try {
    fs.rmSync(dir, { recursive: true, force: true });
  } catch {
    // Ignore cleanup errors.
  }
}

function removeFileQuietly(filePath) {
  try {
    fs.rmSync(filePath, { force: true });
  } catch {
    // Ignore cleanup errors.
  }
}

async function runChromeSite(
  row,
  harPath,
  screenshotPath,
  timeoutSecs,
  chromeExecutable,
  settleMs = CHROME_SETTLE_WAIT_SCHEDULE_MS[0],
  captureBoxes = false
) {
  const tempRoot = fs.mkdtempSync(path.join(os.tmpdir(), "axp-site-cov-chrome-"));
  const homeDir = path.join(tempRoot, "home");
  const configDir = path.join(tempRoot, "config");
  const cacheDir = path.join(tempRoot, "cache");
  fs.mkdirSync(homeDir, { recursive: true });
  fs.mkdirSync(configDir, { recursive: true });
  fs.mkdirSync(cacheDir, { recursive: true });
  fs.mkdirSync(path.dirname(screenshotPath), { recursive: true });

  const harIndex = loadHarIndex(harPath);
  const exactCursors = new Map();
  const baseCursors = new Map();
  const unrecordedRequests = [];
  let firstScriptError = null;
  let browser = null;
  let context = null;
  let peakPssKb = null;
  let sampler = null;
  let status = "ok";
  let visibleText = "";
  let visibleBoxes = null;
  let loadTimeMs = 0;

  const startMs = Date.now();
  try {
    browser = await chromium.launch({
      headless: true,
      executablePath: chromeExecutable,
      args: [
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--disable-crash-reporter",
        `--lang=${LANG}`,
      ],
      env: {
        ...process.env,
        HOME: homeDir,
        XDG_CONFIG_HOME: configDir,
        XDG_CACHE_HOME: cacheDir,
      },
    });

    const browserProc = typeof browser.process === "function" ? browser.process() : null;
    let rootPid = browserProc?.pid ?? findChromeRootPid(process.pid);
    const samplePss = () => {
      if (rootPid === null) {
        rootPid = findChromeRootPid(process.pid);
      }
      const current = sumTreePssKb(rootPid);
      if (current !== null && (peakPssKb === null || current > peakPssKb)) {
        peakPssKb = current;
      }
    };
    samplePss();
    sampler = setInterval(samplePss, 100);

    context = await browser.newContext({
      viewport: VIEWPORT,
      locale: LANG,
      userAgent: USER_AGENT,
      ignoreHTTPSErrors: true,
    });

    await context.addInitScript(deterministicInitScript, {
      clockStartMs: CLOCK_START_MS,
      randomSeed: RANDOM_SEED,
    });

    await context.route("**/*", async (route) => {
      const req = route.request();
      const method = req.method().toUpperCase();
      const url = req.url();
      if (url.startsWith("data:") || url.startsWith("blob:") || url === "about:blank") {
        await route.continue();
        return;
      }

      const exactKey = `${method}\0${url}`;
      const baseKey = `${method}\0${stripQueryAndHash(url)}`;
      const entry =
        nextEntry(harIndex.exact.get(exactKey), exactCursors, exactKey) ??
        nextEntry(harIndex.base.get(baseKey), baseCursors, baseKey);

      if (!entry) {
        unrecordedRequests.push(`${method} ${url}`);
        await route.abort("blockedbyclient");
        return;
      }

      const built = buildResponseFromHarEntry(entry);
      if (built.status < 100 || built.status > 599) {
        unrecordedRequests.push(`${method} ${url}`);
        await route.abort("blockedbyclient");
        return;
      }

      try {
        await route.fulfill({
          status: built.status,
          contentType: built.contentType,
          headers: built.headers,
          body: built.body,
        });
      } catch {
        await route.abort("failed").catch(() => {});
      }
    });

    const page = await context.newPage();
    page.on("pageerror", (err) => {
      if (!firstScriptError) {
        firstScriptError = err?.message ? String(err.message) : String(err);
      }
    });

    await page.goto(row.url, {
      waitUntil: "load",
      timeout: timeoutSecs * 1000,
    });
    await page.waitForTimeout(settleMs);
    samplePss();

    visibleText = await page.evaluate(() => (document.body ? document.body.innerText : ""));
    if (captureBoxes) {
      visibleBoxes = await page.evaluate(extractVisibleBoxesInPage);
    }
    loadTimeMs = Date.now() - startMs;

    await page.screenshot({
      path: screenshotPath,
      fullPage: false,
      timeout: Math.max(5000, timeoutSecs * 1000),
    });
    samplePss();
  } catch (err) {
    loadTimeMs = Date.now() - startMs;
    const msg = err?.message ? String(err.message) : String(err);
    status = /timeout/i.test(msg) ? "timeout" : `error: ${msg}`;
    if (!firstScriptError) {
      firstScriptError = status;
    }
  } finally {
    if (sampler) clearInterval(sampler);
    if (context) await context.close().catch(() => {});
    if (browser) await browser.close().catch(() => {});
    removeDirQuietly(tempRoot);
  }

  return {
    status,
    load_time_ms: loadTimeMs,
    peak_pss_kb: peakPssKb,
    peak_pss_mib: kbToMib(peakPssKb),
    peak_rss_kb: peakPssKb ?? 0,
    visible_text: visibleText,
    ...(captureBoxes ? { visible_boxes: Array.isArray(visibleBoxes) ? visibleBoxes : [] } : {}),
    first_script_error: firstScriptError,
    unrecorded_requests: unrecordedRequests,
    screenshot: screenshotPath,
  };
}

function runCommandWithTimeout(cmd, args, timeoutMs, sampleIntervalMs = 50) {
  return new Promise((resolve) => {
    const startMs = Date.now();
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    let peakPssKb = null;

    const child = spawn(cmd, args, {
      stdio: ["ignore", "pipe", "pipe"],
    });

    const samplePss = () => {
      const current = sumTreePssKb(child.pid);
      if (current !== null && (peakPssKb === null || current > peakPssKb)) {
        peakPssKb = current;
      }
    };
    samplePss();
    const sampler = setInterval(samplePss, sampleIntervalMs);

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGKILL");
    }, timeoutMs);

    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });

    child.on("error", (err) => {
      clearInterval(sampler);
      clearTimeout(timer);
      resolve({
        exitCode: null,
        signal: null,
        timedOut,
        peakPssKb,
        stdout,
        stderr: stderr + (err?.message ? String(err.message) : String(err)),
        elapsedMs: Date.now() - startMs,
      });
    });

    child.on("close", (code, signal) => {
      clearInterval(sampler);
      clearTimeout(timer);
      resolve({
        exitCode: code,
        signal,
        timedOut,
        peakPssKb,
        stdout,
        stderr,
        elapsedMs: Date.now() - startMs,
      });
    });
  });
}

async function runAxpBrowserSite(binaryPath, row, harPath, screenshotPath, timeoutSecs) {
  fs.mkdirSync(path.dirname(screenshotPath), { recursive: true });
  removeFileQuietly(screenshotPath);

  const args = [
    "bench-url",
    row.url,
    "--replay-har",
    harPath,
    "--screenshot-out",
    screenshotPath,
    "--dump-boxes",
    "--user-agent",
    USER_AGENT,
    "--clock-start-ms",
    String(CLOCK_START_MS),
    "--random-seed",
    String(RANDOM_SEED),
    "--timeout-secs",
    String(timeoutSecs),
    "--allow-loopback",
  ];

  const hardTimeoutMs = (timeoutSecs + 15) * 1000;
  const proc = await runCommandWithTimeout(binaryPath, args, hardTimeoutMs);
  const peakPssKb = proc.peakPssKb;

  let parsed = null;
  const trimmedOut = proc.stdout.trim();
  if (trimmedOut) {
    try {
      parsed = JSON.parse(trimmedOut);
    } catch {
      const lastLine = trimmedOut.split(/\r?\n/).reverse().find((l) => l.trim().startsWith("{"));
      if (lastLine) {
        try {
          parsed = JSON.parse(lastLine);
        } catch {
          parsed = null;
        }
      }
    }
  }

  const status = proc.timedOut
    ? "timeout"
    : parsed?.status
      ? String(parsed.status)
      : proc.exitCode === 0
        ? "ok"
        : `crash (rc=${proc.exitCode ?? proc.signal ?? "unknown"})`;

  const loadTimeMs =
    typeof parsed?.elapsed_s === "number"
      ? Math.round(parsed.elapsed_s * 1000)
      : proc.elapsedMs;

  const failed =
    proc.timedOut ||
    (typeof proc.exitCode === "number" && proc.exitCode !== 0) ||
    String(status).toLowerCase().includes("timeout") ||
    String(status).toLowerCase().includes("crash") ||
    String(status).toLowerCase().startsWith("error:");
  let savedScreenshot = null;
  if (!failed && fs.existsSync(screenshotPath)) {
    savedScreenshot = screenshotPath;
  } else {
    removeFileQuietly(screenshotPath);
  }

  return {
    status,
    exit_code: proc.exitCode,
    timed_out: proc.timedOut,
    load_time_ms: loadTimeMs,
    peak_pss_kb: peakPssKb,
    peak_pss_mib: kbToMib(peakPssKb),
    peak_rss_kb: peakPssKb ?? 0,
    visible_text: typeof parsed?.visible_text === "string" ? parsed.visible_text : "",
    visible_boxes: Array.isArray(parsed?.visible_boxes) ? parsed.visible_boxes : [],
    first_script_error: parsed?.first_script_error ?? null,
    last_script_error: parsed?.last_script_error ?? null,
    unrecorded_requests: Array.isArray(parsed?.unrecorded_requests)
      ? parsed.unrecorded_requests
      : [],
    screenshot: savedScreenshot,
    stderr_snippet: proc.stderr ? proc.stderr.trim().slice(0, 400) : null,
  };
}

function normalizeText(s) {
  return String(s || "")
    .replace(/\s+/g, " ")
    .trim()
    .toLowerCase();
}

function extractWords(s) {
  const words = new Set();
  const matches = String(s || "").matchAll(/\p{L}[\p{L}\p{N}_'-]*/gu);
  for (const m of matches) {
    words.add(m[0].toLowerCase());
  }
  return words;
}

function computeWordOverlap(chromeText, browsrText) {
  const chromeWords = extractWords(chromeText);
  if (chromeWords.size === 0) return 1.0;
  const browsrWords = extractWords(browsrText);
  let intersection = 0;
  for (const w of chromeWords) {
    if (browsrWords.has(w)) intersection += 1;
  }
  return intersection / chromeWords.size;
}

const BOX_TOLERANCE_PX = 4;
const BOX_PASS_THRESHOLD = 0.9;
const SSIM_PASS_THRESHOLD = 0.95;

function extractVisibleBoxesInPage() {
  const VIEWPORT_WIDTH = 1280;
  const TWO_SCREEN_HEIGHT = 1440;
  const MAX_TEXT_CHARS = 60;
  const SKIP_TAGS = new Set([
    "script",
    "style",
    "noscript",
    "template",
    "head",
    "meta",
    "link",
    "title",
  ]);

  function round1(value) {
    const r = Math.round(value * 10) / 10;
    return r === 0 ? 0 : r;
  }

  function normalizedTextSnippet(root) {
    const stack = [root];
    let out = "";
    let pendingSpace = false;
    let count = 0;
    let visited = 0;
    while (stack.length > 0 && visited < 200000 && count < MAX_TEXT_CHARS) {
      visited += 1;
      const node = stack.pop();
      if (!node) continue;
      if (node.nodeType === 3) {
        const text = node.nodeValue || "";
        for (const ch of text) {
          if (/\s/.test(ch)) {
            if (count > 0) pendingSpace = true;
            continue;
          }
          if (pendingSpace) {
            out += " ";
            count += 1;
            pendingSpace = false;
            if (count >= MAX_TEXT_CHARS) break;
          }
          out += ch;
          count += 1;
          if (count >= MAX_TEXT_CHARS) break;
        }
      } else if (node.nodeType === 1) {
        const tag = (node.localName || node.tagName || "").toLowerCase();
        if (SKIP_TAGS.has(tag)) continue;
        const kids = node.childNodes;
        for (let i = kids.length - 1; i >= 0; i -= 1) {
          stack.push(kids[i]);
        }
      }
    }
    return out;
  }

  const body = document.body;
  if (!body) return [];

  const results = [];
  const stack = [{ el: body, path: "body" }];
  let visited = 0;
  while (stack.length > 0 && visited < 200000) {
    visited += 1;
    const { el, path: elPath } = stack.pop();
    const cs = getComputedStyle(el);
    if (cs.display === "none") continue;
    const opacity = Number.parseFloat(cs.opacity);
    if (Number.isFinite(opacity) && opacity <= 0) continue;

    if (cs.visibility !== "hidden") {
      const rect = el.getBoundingClientRect();
      const x = rect.x;
      const y = rect.y;
      const w = rect.width;
      const h = rect.height;
      if (
        w > 0 &&
        h > 0 &&
        x < VIEWPORT_WIDTH &&
        x + w > 0 &&
        y < TWO_SCREEN_HEIGHT &&
        y + h > 0
      ) {
        results.push({
          path: elPath,
          text: normalizedTextSnippet(el),
          x: round1(x),
          y: round1(y),
          w: round1(w),
          h: round1(h),
        });
      }
    }

    const counts = new Map();
    const kids = [];
    for (const child of el.children) {
      const tag = (child.localName || child.tagName || "").toLowerCase();
      const nth = counts.get(tag) ?? 0;
      counts.set(tag, nth + 1);
      if (SKIP_TAGS.has(tag)) continue;
      kids.push({ el: child, path: `${elPath}>${tag}:nth(${nth})` });
    }
    for (let i = kids.length - 1; i >= 0; i -= 1) {
      stack.push(kids[i]);
    }
  }
  return results;
}

function computeBoxMatch(chromeBoxes, browsrBoxes) {
  if (!Array.isArray(chromeBoxes)) {
    return null;
  }
  if (chromeBoxes.length === 0) {
    return {
      match_rate: 1.0,
      present_rate: 1.0,
      local_rate: 1.0,
      matched: 0,
      present: 0,
      local_matched: 0,
      total: 0,
      missing: 0,
      mismatched: 0,
    };
  }
  const chromeByPath = new Map();
  for (const cb of chromeBoxes) {
    if (cb && typeof cb.path === "string" && !chromeByPath.has(cb.path)) {
      chromeByPath.set(cb.path, cb);
    }
  }
  const browsrByPath = new Map();
  for (const b of Array.isArray(browsrBoxes) ? browsrBoxes : []) {
    if (b && typeof b.path === "string" && !browsrByPath.has(b.path)) {
      browsrByPath.set(b.path, b);
    }
  }
  let matched = 0;
  let present = 0;
  let localMatched = 0;
  let missing = 0;
  let mismatched = 0;
  for (const cb of chromeBoxes) {
    const bb = browsrByPath.get(cb.path);
    if (!bb) {
      missing += 1;
      continue;
    }
    present += 1;
    const sizeOk =
      Math.abs(bb.w - cb.w) <= BOX_TOLERANCE_PX &&
      Math.abs(bb.h - cb.h) <= BOX_TOLERANCE_PX;
    const absPosOk =
      Math.abs(bb.x - cb.x) <= BOX_TOLERANCE_PX &&
      Math.abs(bb.y - cb.y) <= BOX_TOLERANCE_PX;
    if (sizeOk && absPosOk) {
      matched += 1;
    } else {
      mismatched += 1;
    }
    const sep = cb.path.lastIndexOf(">");
    const parentPath = sep > 0 ? cb.path.slice(0, sep) : null;
    const cp = parentPath ? chromeByPath.get(parentPath) : null;
    const bp = parentPath ? browsrByPath.get(parentPath) : null;
    const dx = cp && bp ? bp.x - cp.x : 0;
    const dy = cp && bp ? bp.y - cp.y : 0;
    const localPosOk =
      Math.abs(bb.x - cb.x - dx) <= BOX_TOLERANCE_PX &&
      Math.abs(bb.y - cb.y - dy) <= BOX_TOLERANCE_PX;
    if (sizeOk && localPosOk) {
      localMatched += 1;
    }
  }
  return {
    match_rate: Number((matched / chromeBoxes.length).toFixed(4)),
    present_rate: Number((present / chromeBoxes.length).toFixed(4)),
    local_rate: Number((localMatched / chromeBoxes.length).toFixed(4)),
    matched,
    present,
    local_matched: localMatched,
    total: chromeBoxes.length,
    missing,
    mismatched,
  };
}

function extractMissingWebApi(firstErr, lastErr) {
  const patterns = [
    /property '([^']+)'\) is not a function/i,
    /ReferenceError:\s*([^ ]+)\s+is not defined/i,
    /Cannot read properties?\s+'?([^']+)'?\s+of/i,
    /([A-Za-z0-9_$.]+)\s+is not a (?:function|constructor)/i,
  ];
  for (const err of [firstErr, lastErr]) {
    if (!err) continue;
    const text = String(err);
    for (const re of patterns) {
      const m = text.match(re);
      if (m && m[1]) return m[1];
    }
  }
  return null;
}

function isCrashedOrTimedOut(entry) {
  if (!entry) return true;
  if (entry.timed_out) return true;
  const st = String(entry.status || "").toLowerCase();
  if (st.includes("timeout") || st.includes("crash") || st.startsWith("error:")) {
    return true;
  }
  if (typeof entry.exit_code === "number" && entry.exit_code !== 0) {
    return true;
  }
  return false;
}

function gradeSite(row, chrome, browsr, chromeBoxes = null, ssim = null) {
  if (row.status === "blocked") {
    return {
      result: "blocked",
      chrome_pass: false,
      required_present: false,
      chrome_required_present: false,
      extra_script_error: false,
      word_overlap: 0,
      box_match_rate: null,
      present_rate: null,
      local_rate: null,
      box_match: null,
      missing_web_api: null,
      first_cause: "blocked",
    };
  }
  if (row.status === "recording incomplete") {
    return {
      result: "recording_incomplete",
      chrome_pass: false,
      required_present: false,
      chrome_required_present: false,
      extra_script_error: false,
      word_overlap: 0,
      box_match_rate: null,
      present_rate: null,
      local_rate: null,
      box_match: null,
      missing_web_api: null,
      first_cause: "recording_incomplete",
    };
  }

  const reqNorm = normalizeText(row.required_text);
  const chromeNorm = normalizeText(chrome.visible_text);
  const browsrNorm = normalizeText(browsr.visible_text);

  const chromeRequiredPresent = reqNorm.length === 0 ? true : chromeNorm.includes(reqNorm);
  const requiredPresent = reqNorm.length === 0 ? true : browsrNorm.includes(reqNorm);

  const chromeFailed = isCrashedOrTimedOut(chrome);
  const browsrFailed = isCrashedOrTimedOut(browsr);

  const chromePass = chromeRequiredPresent && !chromeFailed;
  const wordOverlap = computeWordOverlap(chrome.visible_text, browsr.visible_text);
  const boxMatch = computeBoxMatch(chromeBoxes, browsr.visible_boxes);
  const boxMatchRate = boxMatch ? boxMatch.match_rate : null;
  const presentRate = boxMatch ? boxMatch.present_rate : null;
  const localRate = boxMatch ? boxMatch.local_rate : null;
  const boxesOk = boxMatchRate === null || boxMatchRate >= BOX_PASS_THRESHOLD;
  const ssimOk = typeof ssim === "number" && ssim >= SSIM_PASS_THRESHOLD;
  const extraScriptError = Boolean(browsr.first_script_error && !chrome.first_script_error);
  const missingWebApi = extractMissingWebApi(browsr.first_script_error, browsr.last_script_error);

  let result;
  if (!requiredPresent || browsrFailed) {
    result = "fail";
  } else if (extraScriptError || wordOverlap < 0.9 || !boxesOk || !ssimOk) {
    result = "partial";
  } else {
    result = "pass";
  }

  let firstCause = "none";
  if (browsr.timed_out || String(browsr.status || "").toLowerCase().includes("timeout")) {
    firstCause = "timeout";
  } else if (browsrFailed) {
    const rc = browsr.exit_code ?? browsr.status ?? "unknown";
    firstCause = String(browsr.status || "").startsWith("crash")
      ? browsr.status
      : `crash (rc=${rc})`;
  } else if (result !== "pass" && missingWebApi) {
    firstCause = `missing_api: ${missingWebApi}`;
  } else if (extraScriptError) {
    firstCause = `script_error: ${String(browsr.first_script_error).slice(0, 120)}`;
  } else if (!requiredPresent) {
    firstCause = "missing_required_text";
  } else if (wordOverlap < 0.9) {
    firstCause = `word_overlap (${Math.round(wordOverlap * 100)}%)`;
  } else if (!boxesOk) {
    firstCause = `box_match (${Math.round(boxMatchRate * 100)}%)`;
  } else if (!ssimOk) {
    firstCause =
      typeof ssim === "number" ? `ssim (${(ssim * 100).toFixed(1)}%)` : "ssim (n/a)";
  }

  return {
    result,
    chrome_pass: chromePass,
    required_present: requiredPresent,
    chrome_required_present: chromeRequiredPresent,
    extra_script_error: extraScriptError,
    word_overlap: Number(wordOverlap.toFixed(4)),
    box_match_rate: boxMatchRate,
    present_rate: presentRate,
    local_rate: localRate,
    box_match: boxMatch,
    missing_web_api: missingWebApi,
    first_cause: firstCause,
  };
}

function getChromeVersion(executablePath) {
  const bin = executablePath || "google-chrome";
  const res = spawnSync(bin, ["--version"], { encoding: "utf8" });
  if (res.status === 0 && res.stdout.trim()) {
    return res.stdout.trim();
  }
  return "unknown";
}

function sanitizeChromeVersion(rawVersion) {
  const raw = String(rawVersion || "").trim();
  const match = raw.match(/(\d+(?:\.\d+)+)/);
  if (match) return match[1];
  const sanitized = raw.replace(/[^a-zA-Z0-9._-]+/g, "-").replace(/^-+|-+$/g, "");
  return sanitized || "unknown";
}

function getChromeCachePath(snapshot, chromeVer) {
  return path.join(SITE_COVERAGE_ROOT, `chrome-cache-${snapshot}-${chromeVer}.json`);
}

function getChromeBoxesPath(snapshot, chromeVer) {
  return path.join(SITE_COVERAGE_ROOT, `chrome-boxes-${snapshot}-${chromeVer}.json`);
}

function loadChromeBoxesCache(snapshot, chromeVer) {
  const boxesPath = getChromeBoxesPath(snapshot, chromeVer);
  if (!fs.existsSync(boxesPath)) {
    return { boxesPath, cache: null };
  }
  const existing = JSON.parse(fs.readFileSync(boxesPath, "utf8"));
  return {
    boxesPath,
    cache: {
      snapshot: existing?.snapshot ?? snapshot,
      chrome_version: existing?.chrome_version ?? chromeVer,
      generated_at: existing?.generated_at ?? null,
      sites: existing?.sites && typeof existing.sites === "object" ? existing.sites : {},
    },
  };
}

function writeChromeCache(cachePath, cache) {
  fs.mkdirSync(path.dirname(cachePath), { recursive: true });
  const tmpPath = `${cachePath}.tmp-${process.pid}`;
  fs.writeFileSync(tmpPath, `${JSON.stringify(cache, null, 2)}\n`, "utf8");
  fs.renameSync(tmpPath, cachePath);
}

function loadOrSeedChromeCache(snapshot, chromeVer, generatedAt) {
  const cachePath = getChromeCachePath(snapshot, chromeVer);
  if (fs.existsSync(cachePath)) {
    const existing = JSON.parse(fs.readFileSync(cachePath, "utf8"));
    return {
      cachePath,
      cache: {
        snapshot: existing?.snapshot ?? snapshot,
        chrome_version: existing?.chrome_version ?? chromeVer,
        generated_at: existing?.generated_at ?? generatedAt,
        sites: existing?.sites && typeof existing.sites === "object" ? existing.sites : {},
      },
      seeded: false,
    };
  }

  const cache = {
    snapshot,
    chrome_version: chromeVer,
    generated_at: generatedAt,
    sites: {},
  };
  let seeded = false;

  if (fs.existsSync(CHROME_CACHE_SEED)) {
    try {
      const seedData = JSON.parse(fs.readFileSync(CHROME_CACHE_SEED, "utf8"));
      const seedChromeVer = sanitizeChromeVersion(seedData?.browsers?.chrome);
      if (seedData?.snapshot === snapshot && seedChromeVer === chromeVer) {
        for (const item of seedData?.results ?? []) {
          if (!item?.id || !item?.snapshot || !item?.chrome) continue;
          cache.sites[item.id] = {
            har_snapshot: item.snapshot,
            chrome: item.chrome,
          };
        }
        seeded = Object.keys(cache.sites).length > 0;
        if (seeded) {
          writeChromeCache(cachePath, cache);
        }
      }
    } catch (err) {
      console.warn(
        `Warning: failed to seed Chrome cache from ${CHROME_CACHE_SEED}: ${err?.message ?? err}`
      );
    }
  }

  return { cachePath, cache, seeded };
}

function getBrowsrBuildId(binaryPath) {
  const res = spawnSync(binaryPath, ["--version"], { encoding: "utf8" });
  if (res.status === 0 && res.stdout.trim()) {
    return res.stdout.trim();
  }
  try {
    const st = fs.statSync(binaryPath);
    return `mtime:${st.mtime.toISOString()}`;
  } catch {
    return "unknown";
  }
}

const AD_OR_ANALYTICS_PATTERN =
  /\b(carbonads|doubleclick|googlesyndication|google-analytics|googletagmanager|adservice|pagead|taboola|outbrain|pubmatic|rubiconproject|criteo)\b/i;

function buildUnrecordedNote(browsr, chrome) {
  const urls = [
    ...(Array.isArray(browsr?.unrecorded_requests) ? browsr.unrecorded_requests : []),
    ...(Array.isArray(chrome?.unrecorded_requests) ? chrome.unrecorded_requests : []),
  ];
  const matched = urls.filter((entry) => AD_OR_ANALYTICS_PATTERN.test(String(entry)));
  if (matched.length === 0) return null;
  return "Unrecorded ad/analytics/third-party requests are missing from the HAR snapshot and are not a browser error.";
}

function buildCauses(results) {
  const counts = new Map();
  for (const r of results) {
    if (r.result === "pass" || r.result === "blocked" || r.result === "recording_incomplete") {
      continue;
    }
    const cause = r.first_cause || "unknown";
    counts.set(cause, (counts.get(cause) ?? 0) + 1);
  }
  return Array.from(counts.entries())
    .map(([cause, count]) => ({ cause, count }))
    .sort((a, b) => b.count - a.count || a.cause.localeCompare(b.cause));
}

const SSIM_FILTER =
  "crop=w=min(iw\\,1280):h=min(ih\\,720):x=0:y=0,pad=1280:720:0:0:color=black,format=gray,gblur=sigma=2";

function computeSsim(chromePath, browsrPath) {
  if (!chromePath || !browsrPath) return null;
  if (!fs.existsSync(chromePath) || !fs.existsSync(browsrPath)) return null;
  const filterComplex = `[0:v]${SSIM_FILTER}[a];[1:v]${SSIM_FILTER}[b];[a][b]ssim`;
  const res = spawnSync(
    "ffmpeg",
    ["-hide_banner", "-i", chromePath, "-i", browsrPath, "-lavfi", filterComplex, "-f", "null", "-"],
    { encoding: "utf8" }
  );
  if (res.status !== 0) return null;
  const match = String(res.stderr || "").match(/All:([0-9.]+)/);
  if (!match) return null;
  const val = Number(match[1]);
  return Number.isFinite(val) ? Number(val.toFixed(4)) : null;
}

function buildSummary(results) {
  let pass = 0;
  let partial = 0;
  let fail = 0;
  let blocked = 0;
  let recordingIncomplete = 0;
  let chromePass = 0;
  let overlapSum = 0;
  let boxRateSum = 0;
  let presentRateSum = 0;
  let localRateSum = 0;
  let boxScoredCount = 0;
  let ssimSum = 0;
  let ssimScoredCount = 0;
  let scoredCount = 0;

  for (const r of results) {
    if (r.result === "pass") pass += 1;
    else if (r.result === "partial") partial += 1;
    else if (r.result === "fail") fail += 1;
    else if (r.result === "blocked") blocked += 1;
    else if (r.result === "recording_incomplete") recordingIncomplete += 1;

    if (r.result !== "blocked" && r.result !== "recording_incomplete") {
      scoredCount += 1;
      overlapSum += r.word_overlap;
      if (typeof r.box_match_rate === "number") {
        boxScoredCount += 1;
        boxRateSum += r.box_match_rate;
        presentRateSum += typeof r.present_rate === "number" ? r.present_rate : 0;
        localRateSum += typeof r.local_rate === "number" ? r.local_rate : 0;
      }
      if (typeof r.ssim === "number") {
        ssimScoredCount += 1;
        ssimSum += r.ssim;
      }
      if (r.chrome_pass) chromePass += 1;
    }
  }

  return {
    total: results.length,
    scored: scoredCount,
    pass,
    partial,
    fail,
    blocked,
    recording_incomplete: recordingIncomplete,
    chrome_pass: chromePass,
    avg_word_overlap: scoredCount > 0 ? Number((overlapSum / scoredCount).toFixed(4)) : 0,
    avg_present_rate:
      boxScoredCount > 0 ? Number((presentRateSum / boxScoredCount).toFixed(4)) : null,
    avg_local_rate:
      boxScoredCount > 0 ? Number((localRateSum / boxScoredCount).toFixed(4)) : null,
    avg_box_match_rate:
      boxScoredCount > 0 ? Number((boxRateSum / boxScoredCount).toFixed(4)) : null,
    box_scored: boxScoredCount,
    avg_ssim: ssimScoredCount > 0 ? Number((ssimSum / ssimScoredCount).toFixed(4)) : null,
    ssim_scored: ssimScoredCount,
  };
}

function printComparison(oldData, newResults) {
  const oldById = new Map();
  for (const item of oldData?.results ?? []) {
    oldById.set(item.id, item);
  }

  const improved = [];
  const worsened = [];

  for (const cur of newResults) {
    const prev = oldById.get(cur.id);
    if (!prev) continue;
    const oldRank = RESULT_RANK[prev.result];
    const newRank = RESULT_RANK[cur.result];
    if (oldRank === undefined || newRank === undefined) continue;
    if (newRank > oldRank) {
      improved.push({ id: cur.id, url: cur.url, from: prev.result, to: cur.result });
    } else if (newRank < oldRank) {
      worsened.push({ id: cur.id, url: cur.url, from: prev.result, to: cur.result });
    }
  }

  console.log(`\nComparison (${improved.length} improved, ${worsened.length} worsened):`);
  for (const item of improved) {
    console.log(`  IMPROVED ${item.id}: ${item.from} -> ${item.to} (${item.url})`);
  }
  for (const item of worsened) {
    console.log(`  WORSENED ${item.id}: ${item.from} -> ${item.to} (${item.url})`);
  }
}

function compareChromeCaptures(row, runA, runB) {
  const statusA = String(runA?.status ?? "").trim();
  const statusB = String(runB?.status ?? "").trim();
  const statusMatch = statusA === statusB;

  const reqNorm = normalizeText(row?.required_text);
  const normA = normalizeText(runA?.visible_text);
  const normB = normalizeText(runB?.visible_text);

  const requiredA = reqNorm.length === 0 ? true : normA.includes(reqNorm);
  const requiredB = reqNorm.length === 0 ? true : normB.includes(reqNorm);
  const requiredMatch = requiredA === requiredB;

  const exactTextMatch = normA === normB;

  const wordsA = extractWords(runA?.visible_text);
  const wordsB = extractWords(runB?.visible_text);
  const wordCountA = wordsA.size;
  const wordCountB = wordsB.size;
  const wordDelta = wordCountB - wordCountA;

  const textLenA = normA.length;
  const textLenB = normB.length;
  const textLenDelta = textLenB - textLenA;

  const overlapAB = computeWordOverlap(runA?.visible_text, runB?.visible_text);
  const overlapBA = computeWordOverlap(runB?.visible_text, runA?.visible_text);
  const minWordOverlap = Math.min(overlapAB, overlapBA);

  const reasons = [];
  if (!statusMatch) reasons.push(`status mismatch (${statusA} vs ${statusB})`);
  if (!requiredMatch) reasons.push(`required_present mismatch (${requiredA} vs ${requiredB})`);
  if (!exactTextMatch) reasons.push(`visible_text mismatch`);

  return {
    stable: statusMatch && requiredMatch && exactTextMatch,
    status_match: statusMatch,
    status_a: statusA,
    status_b: statusB,
    required_match: requiredMatch,
    required_a: requiredA,
    required_b: requiredB,
    exact_text_match: exactTextMatch,
    word_count_a: wordCountA,
    word_count_b: wordCountB,
    word_delta: wordDelta,
    text_len_a: textLenA,
    text_len_b: textLenB,
    text_len_delta: textLenDelta,
    overlap_ab: Number(overlapAB.toFixed(4)),
    overlap_ba: Number(overlapBA.toFixed(4)),
    min_word_overlap: Number(minWordOverlap.toFixed(4)),
    reason: reasons.length > 0 ? reasons.join("; ") : "match",
  };
}

function formatChromeDiff(comparison) {
  return (
    `${comparison.reason} | ` +
    `words ${comparison.word_count_a} vs ${comparison.word_count_b} (delta=${comparison.word_delta}) | ` +
    `chars ${comparison.text_len_a} vs ${comparison.text_len_b} (delta=${comparison.text_len_delta}) | ` +
    `overlap=${(comparison.min_word_overlap * 100).toFixed(2)}%`
  );
}

async function captureStableChromeSite(row, harPath, screenshotPath, timeoutSecs, chromeExecutable) {
  const run1Png = `${screenshotPath}.run1.png`;
  const run2Png = `${screenshotPath}.run2.png`;
  let lastComparison = null;
  let lastSettleMs = CHROME_SETTLE_WAIT_SCHEDULE_MS[0];

  for (let i = 0; i < CHROME_SETTLE_WAIT_SCHEDULE_MS.length; i += 1) {
    const settleMs = CHROME_SETTLE_WAIT_SCHEDULE_MS[i];
    lastSettleMs = settleMs;

    const run1 = await runChromeSite(row, harPath, run1Png, timeoutSecs, chromeExecutable, settleMs);
    const run2 = await runChromeSite(row, harPath, run2Png, timeoutSecs, chromeExecutable, settleMs);
    const comparison = compareChromeCaptures(row, run1, run2);
    lastComparison = comparison;

    if (comparison.stable) {
      fs.mkdirSync(path.dirname(screenshotPath), { recursive: true });
      if (fs.existsSync(run1Png)) {
        fs.renameSync(run1Png, screenshotPath);
      }
      removeFileQuietly(run2Png);

      const stability = {
        stable: true,
        verified_at: new Date().toISOString(),
        settle_ms: settleMs,
        attempts: i + 1,
        ...comparison,
      };
      return {
        stable: true,
        chrome: {
          ...run1,
          screenshot: screenshotPath,
          stability,
        },
        comparison,
        attempts: i + 1,
        settle_ms: settleMs,
      };
    }

    console.log(
      `  UNSTABLE ${row.id} (settle=${settleMs}ms, attempt=${i + 1}/${CHROME_SETTLE_WAIT_SCHEDULE_MS.length}): ${formatChromeDiff(comparison)}`
    );
    removeFileQuietly(run1Png);
    removeFileQuietly(run2Png);
  }

  return {
    stable: false,
    chrome: null,
    comparison: lastComparison,
    attempts: CHROME_SETTLE_WAIT_SCHEDULE_MS.length,
    settle_ms: lastSettleMs,
  };
}

async function runVerifyChromeCache(rows, opts, chromeCachePath, chromeCache, chromeVer, chromeExecutable) {
  let checked = 0;
  let stableCount = 0;
  let updatedCount = 0;
  let blockedCount = 0;
  let missingHarCount = 0;
  const rejected = [];

  for (const row of rows) {
    if (row.status === "blocked") {
      blockedCount += 1;
      console.log(`${row.id}: blocked (${row.url})`);
      continue;
    }
    if (row.status === "recording incomplete") {
      console.log(`${row.id}: recording_incomplete (${row.url})`);
      continue;
    }

    const har = resolveHar(opts.snapshot, row.id);
    if (!har.snapshot) {
      missingHarCount += 1;
      console.log(`${row.id}: skipped (missing HAR ${har.path})`);
      continue;
    }

    checked += 1;
    const shotDir = path.join(SCREENSHOTS_ROOT, opts.snapshot);
    const chromePng = path.join(shotDir, `${row.id}-chrome.png`);
    const cachedEntry = chromeCache.sites[row.id];

    const res = await captureStableChromeSite(
      row,
      har.path,
      chromePng,
      opts.timeoutSecs,
      chromeExecutable
    );

    if (res.stable) {
      stableCount += 1;
      let cacheStatus = "stable";
      if (cachedEntry?.chrome) {
        const vsCache = compareChromeCaptures(row, cachedEntry.chrome, res.chrome);
        if (!vsCache.stable) {
          updatedCount += 1;
          cacheStatus = `updated (vs cache: ${formatChromeDiff(vsCache)})`;
        }
      } else {
        updatedCount += 1;
        cacheStatus = "added";
      }

      chromeCache.chrome_version = chromeVer;
      chromeCache.sites[row.id] = {
        har_snapshot: har.snapshot,
        chrome: res.chrome,
        stability: res.chrome.stability,
      };
      chromeCache.generated_at = new Date().toISOString();
      writeChromeCache(chromeCachePath, chromeCache);
      console.log(
        `${row.id}: ${cacheStatus} | settle=${res.settle_ms}ms | attempts=${res.attempts} | words=${res.comparison.word_count_a}`
      );
    } else {
      rejected.push({
        id: row.id,
        url: row.url,
        attempts: res.attempts,
        settle_ms: res.settle_ms,
        diff: formatChromeDiff(res.comparison),
      });
      if (cachedEntry) {
        delete chromeCache.sites[row.id];
        chromeCache.generated_at = new Date().toISOString();
        writeChromeCache(chromeCachePath, chromeCache);
      }
      console.log(
        `${row.id}: REJECTED (unstable after ${res.attempts} attempts, max settle=${res.settle_ms}ms) | ${formatChromeDiff(res.comparison)}`
      );
    }
  }

  console.log(
    `\nChrome cache verification: checked=${checked} stable=${stableCount} updated=${updatedCount} rejected=${rejected.length} blocked=${blockedCount} missing_har=${missingHarCount}`
  );
  console.log(`Cache: ${chromeCachePath}`);
  if (rejected.length > 0) {
    console.log("\nRejected unstable Chrome captures:");
    for (const item of rejected) {
      console.log(`  ${item.id}: ${item.diff} (${item.url})`);
    }
    process.exitCode = 1;
  }
}

async function runRecordChromeBoxes(rows, opts, chromeVer, chromeExecutable) {
  const { boxesPath, cache: existing } = loadChromeBoxesCache(opts.snapshot, chromeVer);
  const cache = existing ?? {
    snapshot: opts.snapshot,
    chrome_version: chromeVer,
    generated_at: new Date().toISOString(),
    sites: {},
  };
  let recorded = 0;
  let skipped = 0;
  let failed = 0;
  const tmpPng = path.join(os.tmpdir(), `axp-boxes-${process.pid}.png`);

  for (const row of rows) {
    if (row.status === "blocked" || row.status === "recording incomplete") {
      skipped += 1;
      console.log(`${row.id}: skipped (${row.status})`);
      continue;
    }
    const har = resolveHar(opts.snapshot, row.id);
    if (!har.snapshot) {
      skipped += 1;
      console.log(`${row.id}: skipped (missing HAR ${har.path})`);
      continue;
    }
    const res = await runChromeSite(
      row,
      har.path,
      tmpPng,
      opts.timeoutSecs,
      chromeExecutable,
      CHROME_SETTLE_WAIT_SCHEDULE_MS[0],
      true
    );
    removeFileQuietly(tmpPng);
    if (isCrashedOrTimedOut(res)) {
      failed += 1;
      console.log(`${row.id}: failed (${res.status})`);
      continue;
    }
    const boxes = Array.isArray(res.visible_boxes) ? res.visible_boxes : [];
    cache.sites[row.id] = {
      har_snapshot: har.snapshot,
      boxes,
    };
    cache.generated_at = new Date().toISOString();
    writeChromeCache(boxesPath, cache);
    recorded += 1;
    console.log(`${row.id}: recorded ${boxes.length} boxes`);
  }

  console.log(`\nChrome boxes recorded: ok=${recorded} failed=${failed} skipped=${skipped}`);
  console.log(`Boxes cache: ${boxesPath}`);
  if (failed > 0) process.exitCode = 1;
}

function findLatestResultJson() {
  if (!fs.existsSync(RESULTS_ROOT)) {
    throw new Error(`Results directory not found: ${RESULTS_ROOT}`);
  }
  const files = fs
    .readdirSync(RESULTS_ROOT)
    .filter((f) => f.endsWith(".json"))
    .map((f) => {
      const full = path.join(RESULTS_ROOT, f);
      return { full, mtimeMs: fs.statSync(full).mtimeMs };
    })
    .sort((a, b) => b.mtimeMs - a.mtimeMs);
  if (files.length === 0) {
    throw new Error(`No result JSON files found in ${RESULTS_ROOT}`);
  }
  return files[0].full;
}

function fmtRect(r) {
  return r ? `(${r.x}, ${r.y}, ${r.w}, ${r.h})` : "none";
}

function runFirstDiff(siteId, opts, chromeVer) {
  const { boxesPath, cache: chromeBoxesCache } = loadChromeBoxesCache(opts.snapshot, chromeVer);
  if (!chromeBoxesCache) {
    throw new Error(`Chrome boxes cache not found: ${boxesPath}`);
  }
  const chromeEntry = chromeBoxesCache.sites?.[siteId];
  if (!chromeEntry || !Array.isArray(chromeEntry.boxes)) {
    throw new Error(`No Chrome boxes recorded for ${siteId} in ${boxesPath}`);
  }
  const resultsPath = opts.resultsPath ? path.resolve(opts.resultsPath) : findLatestResultJson();
  const resultsData = JSON.parse(fs.readFileSync(resultsPath, "utf8"));
  const siteResult = (resultsData.results ?? []).find((r) => r.id === siteId);
  if (!siteResult) {
    throw new Error(`Site ${siteId} not found in ${resultsPath}`);
  }
  const browsrBoxes = Array.isArray(siteResult.browsr?.visible_boxes)
    ? siteResult.browsr.visible_boxes
    : [];

  const chromeByPath = new Map();
  for (const cb of chromeEntry.boxes) {
    if (cb && typeof cb.path === "string" && !chromeByPath.has(cb.path)) {
      chromeByPath.set(cb.path, cb);
    }
  }
  const browsrByPath = new Map();
  for (const bb of browsrBoxes) {
    if (bb && typeof bb.path === "string" && !browsrByPath.has(bb.path)) {
      browsrByPath.set(bb.path, bb);
    }
  }

  console.log(
    `== ${siteId} ${siteResult.url} (chrome=${chromeByPath.size} browsr=${browsrByPath.size} results=${path.basename(resultsPath)})`
  );
  let shown = 0;
  for (const [elPath, cb] of chromeByPath.entries()) {
    const sep = elPath.lastIndexOf(">");
    const parentPath = sep > 0 ? elPath.slice(0, sep) : elPath;
    const bb = browsrByPath.get(elPath);
    const cp = chromeByPath.get(parentPath);
    const bp = browsrByPath.get(parentPath);
    const tail = elPath.slice(-70);
    const snippet = JSON.stringify(String(cb.text || "").slice(0, 25));

    if (!bb) {
      if (parentPath !== elPath && !bp) continue;
      console.log(`  MISS ${tail} ${fmtRect(cb)} ${snippet}`);
      shown += 1;
    } else {
      const dx = cp && bp && parentPath !== elPath ? bp.x - cp.x : 0;
      const dy = cp && bp && parentPath !== elPath ? bp.y - cp.y : 0;
      if (
        Math.abs(bb.x - cb.x - dx) > BOX_TOLERANCE_PX ||
        Math.abs(bb.y - cb.y - dy) > BOX_TOLERANCE_PX ||
        Math.abs(bb.w - cb.w) > BOX_TOLERANCE_PX ||
        Math.abs(bb.h - cb.h) > BOX_TOLERANCE_PX
      ) {
        console.log(`  DIFF ${tail} C ${fmtRect(cb)} B ${fmtRect(bb)} ${snippet}`);
        shown += 1;
      }
    }
    if (shown >= opts.limit) break;
  }
  if (shown === 0) {
    console.log("  (no first diffs within tolerance)");
  }
}

function escapeDrawtext(text) {
  return String(text).replace(/\\/g, "\\\\").replace(/:/g, "\\:").replace(/'/g, "\\'");
}

function buildComparisonSheet(opts) {
  const resultsPath = opts.resultsPath ? path.resolve(opts.resultsPath) : findLatestResultJson();
  const resultsData = JSON.parse(fs.readFileSync(resultsPath, "utf8"));
  const items = Array.isArray(resultsData.results) ? resultsData.results : [];
  const pairs = [];
  for (const item of items) {
    if (!item?.id) continue;
    if (opts.only && !opts.only.has(item.id)) continue;
    if (item.result === "blocked" || item.result === "recording_incomplete") continue;
    const chromePng = item.chrome?.screenshot || null;
    if (!chromePng || !fs.existsSync(chromePng)) continue;
    const browsrPng = item.browsr?.screenshot || null;
    const hasBrowsr = Boolean(browsrPng && fs.existsSync(browsrPng));
    const ssimVal =
      typeof item.ssim === "number"
        ? item.ssim
        : hasBrowsr
          ? computeSsim(chromePng, browsrPng)
          : null;
    pairs.push({
      id: item.id,
      chromePng,
      browsrPng: hasBrowsr ? browsrPng : null,
      ssim: ssimVal,
    });
  }
  if (pairs.length === 0) {
    throw new Error(`No renderable site screenshots found in ${resultsPath}`);
  }
  const perSheet = 18;
  const cols = 3;
  const thumbW = 320;
  const thumbH = 180;
  const gap = 8;
  const labelH = 20;
  const cellW = thumbW * 2 + gap;
  const cellH = thumbH + labelH;
  const numSheets = Math.ceil(pairs.length / perSheet);
  const ext = path.extname(opts.sheetOut) || ".png";
  const base = opts.sheetOut.slice(0, opts.sheetOut.length - path.extname(opts.sheetOut).length);

  for (let s = 0; s < numSheets; s += 1) {
    const chunk = pairs.slice(s * perSheet, (s + 1) * perSheet);
    const rowsN = Math.ceil(chunk.length / cols);
    const sheetW = cols * (cellW + gap) + gap;
    const sheetH = rowsN * (cellH + gap) + gap;

    const args = ["-y", "-f", "lavfi", "-i", `color=c=#1e1e1e:s=${sheetW}x${sheetH}:d=1`];
    const filters = [];
    let inputIdx = 1;
    let prevLabel = "0:v";

    for (let idx = 0; idx < chunk.length; idx += 1) {
      const { id: sid, chromePng: cpath, browsrPng: bpath, ssim: ssimVal } = chunk[idx];
      args.push("-i", cpath);
      const ci = inputIdx++;
      const r = Math.floor(idx / cols);
      const c = idx % cols;
      const x = gap + c * (cellW + gap);
      const y = gap + r * (cellH + gap);
      const rawLabel =
        ssimVal !== null
          ? `${sid} (ssim=${ssimVal.toFixed(3)})`
          : bpath
            ? sid
            : `${sid} (no picture)`;
      const label = escapeDrawtext(rawLabel);

      filters.push(`[${ci}:v]scale=${thumbW}:${thumbH},format=rgb24[c${idx}]`);
      if (bpath) {
        args.push("-i", bpath);
        const bi = inputIdx++;
        filters.push(`[${bi}:v]scale=${thumbW}:${thumbH},format=rgb24[b${idx}]`);
      } else {
        filters.push(
          `color=c=#2b2b2b:s=${thumbW}x${thumbH}:d=1,format=rgb24,drawtext=text='no picture':x=(w-text_w)/2:y=(h-text_h)/2:fontsize=14:fontcolor=#aaaaaa[b${idx}]`
        );
      }
      filters.push(
        `[c${idx}]pad=${cellW}:${thumbH}:0:0:color=#1e1e1e[cp${idx}]`,
        `[cp${idx}][b${idx}]overlay=${thumbW + gap}:0[pair${idx}]`,
        `[pair${idx}]pad=${cellW}:${cellH}:0:${labelH}:color=#1e1e1e,drawtext=text='${label}':x=4:y=3:fontsize=12:fontcolor=#f0f0f0[cell${idx}]`,
        `[${prevLabel}][cell${idx}]overlay=${x}:${y}[s${idx}]`
      );
      prevLabel = `s${idx}`;
    }

    const dest = numSheets === 1 ? opts.sheetOut : `${base}${s + 1}${ext}`;
    fs.mkdirSync(path.dirname(path.resolve(dest)), { recursive: true });
    args.push("-filter_complex", filters.join(";"), "-map", `[${prevLabel}]`, "-frames:v", "1", dest);
    const res = spawnSync("ffmpeg", args, { encoding: "utf8" });
    if (res.status !== 0) {
      throw new Error(`Failed to build comparison sheet with ffmpeg: ${res.stderr || res.stdout}`);
    }
    console.log(dest);
  }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.sheetOut) {
    buildComparisonSheet(opts);
    return;
  }

  const sha = getGitShortSha();
  const now = new Date();
  const runAt = now.toISOString();
  const stamp = formatTimestamp(now);

  const snapshotDir = path.join(SITE_COVERAGE_ROOT, opts.snapshot);
  if (!fs.existsSync(snapshotDir)) {
    throw new Error(`Snapshot directory not found: ${snapshotDir}`);
  }

  const chromeExecutable = findChromeExecutable();
  const chromeVersionRaw = getChromeVersion(chromeExecutable);
  const chromeVer = sanitizeChromeVersion(chromeVersionRaw);
  const {
    cachePath: chromeCachePath,
    cache: chromeCache,
    seeded: chromeCacheSeeded,
  } = loadOrSeedChromeCache(opts.snapshot, chromeVer, runAt);
  if (chromeCacheSeeded) {
    console.log(
      `Seeded Chrome cache (${Object.keys(chromeCache.sites).length} sites) from ${CHROME_CACHE_SEED} -> ${chromeCachePath}`
    );
  }

  let rows = parseSitesTsv(SITES_TSV);
  if (opts.only) {
    rows = rows.filter((r) => opts.only.has(r.id));
  }

  if (opts.firstDiff) {
    runFirstDiff(opts.firstDiff, opts, chromeVer);
    return;
  }

  if (opts.recordChromeBoxes) {
    await runRecordChromeBoxes(rows, opts, chromeVer, chromeExecutable);
    return;
  }

  if (opts.verifyChromeCache) {
    await runVerifyChromeCache(
      rows,
      opts,
      chromeCachePath,
      chromeCache,
      chromeVer,
      chromeExecutable
    );
    return;
  }

  const { boxesPath: chromeBoxesPath, cache: chromeBoxesCache } = loadChromeBoxesCache(
    opts.snapshot,
    chromeVer
  );
  if (!chromeBoxesCache) {
    console.log(`Note: Chrome boxes cache not found (${chromeBoxesPath}); reporting boxes=n/a.`);
  }

  const binaryPath = opts.binary ?? `/mnt/tmp/axp-bench/${sha}/axp-browser`;
  if (path.basename(binaryPath) !== "axp-browser") {
    throw new Error(`--binary must keep file name 'axp-browser', got: ${binaryPath}`);
  }
  if (!fs.existsSync(binaryPath)) {
    throw new Error(`axp-browser binary not found: ${binaryPath}`);
  }

  const outPath = opts.out ?? path.join(RESULTS_ROOT, `${sha}-${stamp}.json`);

  const results = [];
  for (const row of rows) {
    if (row.status === "blocked") {
      const blockedGrade = gradeSite(row, null, null);
      results.push({
        id: row.id,
        group: row.group,
        url: row.url,
        required_text: row.required_text,
        site_status: row.status,
        ...blockedGrade,
        ssim: null,
        chrome: null,
        browsr: null,
      });
      console.log(`${row.id}: blocked (${row.url})`);
      continue;
    }
    if (row.status === "recording incomplete") {
      const incompleteGrade = gradeSite(row, null, null);
      results.push({
        id: row.id,
        group: row.group,
        url: row.url,
        required_text: row.required_text,
        site_status: row.status,
        ...incompleteGrade,
        ssim: null,
        chrome: null,
        browsr: null,
      });
      console.log(`${row.id}: recording_incomplete (${row.url})`);
      continue;
    }

    const har = resolveHar(opts.snapshot, row.id);
    if (!har.snapshot) {
      const missingGrade = {
        result: "fail",
        chrome_pass: false,
        required_present: false,
        chrome_required_present: false,
        extra_script_error: false,
        word_overlap: 0,
        missing_web_api: null,
        first_cause: `missing_har: ${har.path}`,
      };
      results.push({
        id: row.id,
        group: row.group,
        url: row.url,
        required_text: row.required_text,
        site_status: row.status,
        snapshot: null,
        ...missingGrade,
        ssim: null,
        chrome: null,
        browsr: null,
      });
      console.log(`${row.id}: fail (missing HAR ${har.path})`);
      continue;
    }

    const harPath = har.path;
    const shotDir = path.join(SCREENSHOTS_ROOT, opts.snapshot);
    const chromePng = path.join(shotDir, `${row.id}-chrome.png`);
    const browsrPng = path.join(shotDir, `${row.id}-browsr.png`);

    const cachedEntry = chromeCache.sites[row.id];
    const cacheHit =
      !opts.refreshChrome &&
      chromeCache.chrome_version === chromeVer &&
      cachedEntry &&
      cachedEntry.har_snapshot === har.snapshot &&
      cachedEntry.chrome;

    let chrome;
    let chromeSource = "cached";
    if (cacheHit) {
      chrome = cachedEntry.chrome;
    } else {
      const stableRes = await captureStableChromeSite(
        row,
        harPath,
        chromePng,
        opts.timeoutSecs,
        chromeExecutable
      );
      if (stableRes.stable) {
        chrome = stableRes.chrome;
        chromeSource = `fresh:${stableRes.attempts}`;
        chromeCache.sites[row.id] = {
          har_snapshot: har.snapshot,
          chrome,
          stability: chrome.stability,
        };
        chromeCache.generated_at = new Date().toISOString();
        writeChromeCache(chromeCachePath, chromeCache);
      } else {
        chromeSource = "rejected";
        chrome = {
          status: "unstable_chrome_capture",
          load_time_ms: 0,
          peak_pss_kb: null,
          peak_pss_mib: null,
          peak_rss_kb: 0,
          visible_text: "",
          first_script_error: `unstable Chrome capture after ${stableRes.attempts} attempts: ${formatChromeDiff(stableRes.comparison)}`,
          unrecorded_requests: [],
          screenshot: chromePng,
          stability: {
            stable: false,
            verified_at: new Date().toISOString(),
            settle_ms: stableRes.settle_ms,
            attempts: stableRes.attempts,
            ...stableRes.comparison,
          },
        };
        console.log(
          `${row.id}: Chrome capture REJECTED (not cached) | ${formatChromeDiff(stableRes.comparison)}`
        );
      }
    }
    const browsr = await runAxpBrowserSite(
      binaryPath,
      row,
      harPath,
      browsrPng,
      opts.timeoutSecs
    );
    const chromeBoxesEntry = chromeBoxesCache?.sites?.[row.id];
    const chromeBoxes =
      chromeBoxesEntry && chromeBoxesEntry.har_snapshot === har.snapshot
        ? chromeBoxesEntry.boxes
        : null;
    const ssim =
      !isCrashedOrTimedOut(chrome) && !isCrashedOrTimedOut(browsr)
        ? computeSsim(chrome?.screenshot, browsr?.screenshot)
        : null;
    const grade = gradeSite(row, chrome, browsr, chromeBoxes, ssim);
    const note = buildUnrecordedNote(browsr, chrome);

    results.push({
      id: row.id,
      group: row.group,
      url: row.url,
      required_text: row.required_text,
      site_status: row.status,
      snapshot: har.snapshot,
      ...grade,
      ssim,
      ...(note ? { note } : {}),
      chrome,
      browsr,
    });

    const chromePss = chrome.peak_pss_mib !== null ? `${chrome.peak_pss_mib.toFixed(1)}MiB` : "n/a";
    const browsrPss = browsr.peak_pss_mib !== null ? `${browsr.peak_pss_mib.toFixed(1)}MiB` : "n/a";
    const presentLabel =
      grade.present_rate !== null ? `${(grade.present_rate * 100).toFixed(1)}%` : "n/a";
    const localLabel =
      grade.local_rate !== null ? `${(grade.local_rate * 100).toFixed(1)}%` : "n/a";
    const boxesLabel =
      grade.box_match_rate !== null ? `${(grade.box_match_rate * 100).toFixed(1)}%` : "n/a";
    const ssimLabel = ssim !== null ? ssim.toFixed(4) : "n/a";
    console.log(
      `${row.id}: ${grade.result} | words=${(grade.word_overlap * 100).toFixed(1)}% | present=${presentLabel} | local=${localLabel} | boxes=${boxesLabel} | ssim=${ssimLabel} | pss(chrome=${chromePss} [${chromeSource}], browsr=${browsrPss}) | cause=${grade.first_cause}`
    );
  }

  const summary = buildSummary(results);
  const causes = buildCauses(results);

  const output = {
    commit: sha,
    snapshot: opts.snapshot,
    recorded_at: runAt,
    run_at: runAt,
    memory_metric: "pss_smaps_rollup",
    browsers: {
      chrome: chromeVersionRaw,
      browsr_binary: binaryPath,
      browsr_build_id: getBrowsrBuildId(binaryPath),
    },
    summary,
    causes,
    results,
  };

  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, `${JSON.stringify(output, null, 2)}\n`, "utf8");

  const avgPresent =
    summary.avg_present_rate !== null
      ? `${(summary.avg_present_rate * 100).toFixed(1)}%`
      : "n/a";
  const avgLocal =
    summary.avg_local_rate !== null
      ? `${(summary.avg_local_rate * 100).toFixed(1)}%`
      : "n/a";
  const avgBoxes =
    summary.avg_box_match_rate !== null
      ? `${(summary.avg_box_match_rate * 100).toFixed(1)}%`
      : "n/a";
  const avgSsim = summary.avg_ssim !== null ? summary.avg_ssim.toFixed(4) : "n/a";
  console.log(
    `\nSummary: pass=${summary.pass} partial=${summary.partial} fail=${summary.fail} blocked=${summary.blocked} recording_incomplete=${summary.recording_incomplete} chrome_pass=${summary.chrome_pass}/${summary.scored} avg_words=${(summary.avg_word_overlap * 100).toFixed(1)}% avg_present=${avgPresent} avg_local=${avgLocal} avg_boxes=${avgBoxes} avg_ssim=${avgSsim}`
  );
  console.log(`Output: ${outPath}`);

  if (opts.compare) {
    const oldData = JSON.parse(fs.readFileSync(opts.compare, "utf8"));
    printComparison(oldData, results);
  }
}

main().catch((err) => {
  console.error(err?.message ? String(err.message) : String(err));
  process.exit(1);
});
