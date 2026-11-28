/**
 * 岛仔一键打包脚本（bun 驱动）
 *
 *   bun run package                          # 完整打包：release 编译 + 安装包 + ZIP + SHA256
 *   bun run package -- --skip-build          # 跳过编译，复用已有 release 产物
 *   bun run package -- --download-nsis       # 未检测到 NSIS 时自动下载到 D:\tool\nsis
 *   bun run package -- --out D:\some\dir     # 指定输出目录（默认 项目根/dist）
 *
 * 内置环境（与 scripts/dev.ts 保持一致）：
 *   - MSVC 工具链 + Windows SDK 的 PATH / LIB / INCLUDE 自动探测
 *   - CARGO_HOME / RUSTUP_HOME
 *   - DAOZAI_DATA_DIR = D:\tmp\daozai-testdata（测试数据隔离）
 *
 * 实际打包逻辑复用 scripts/package.ps1（已验证），本脚本只负责准备环境与参数。
 */

import { existsSync, mkdirSync, readFileSync, readdirSync, rmdirSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

// ---------- 内置配置（按需修改这里，与 dev.ts 同步） ----------
const DATA_DIR = "D:\\tmp\\daozai-testdata";
const CARGO_HOME = "D:\\tool\\sdk\\cargo";
const RUSTUP_HOME = "D:\\tool\\sdk\\rustup";
const CARGO_BIN = join(CARGO_HOME, "bin");
const VCTOOLS_ROOT = "D:\\tool\\vctools\\VC\\Tools\\MSVC";
const SDK_LIB_ROOT = "C:\\Program Files (x86)\\Windows Kits\\10\\Lib";
const SDK_INC_ROOT = "C:\\Program Files (x86)\\Windows Kits\\10\\Include";
const NSIS_CACHE = "D:\\tool\\nsis";
const NSIS_ROOTS = [
  NSIS_CACHE,
  "D:\\tool\\nsis-portable",
  process.env["ProgramFiles(x86)"] ? join(process.env["ProgramFiles(x86)"], "NSIS") : "",
  process.env.NSIS_HOME ?? "",
].filter(Boolean);
// -------------------------------------------------------------

const ROOT = dirname(import.meta.dir); // scripts/ 的父目录 = 项目根
const PSEP = ";"; // Windows PATH 分隔符

/** 从目录里选出版本号最大的子目录 */
function pickLatest(dir: string, filter?: (name: string) => boolean): string | null {
  if (!existsSync(dir)) return null;
  const names = readdirSync(dir, { withFileTypes: true })
    .filter((d) => d.isDirectory() && (!filter || filter(d.name)))
    .map((d) => d.name)
    .sort();
  return names.length ? names[names.length - 1] : null;
}

function help() {
  console.log(`岛仔一键打包（bun 驱动）

用法:
  bun run package                          完整打包（release 编译 + 安装包 + ZIP + SHA256）
  bun run package -- --skip-build          跳过编译，复用 target/.../release/daozai.exe
  bun run package -- --download-nsis       未检测到 NSIS 时自动下载到 ${NSIS_CACHE}
  bun run package -- --out <目录>          指定输出目录（默认 项目根/dist）

产物:
  <输出目录>/Daozai-Setup-v<版本>-x64.exe   NSIS 安装包
  <输出目录>/Daozai-v<版本>-windows-x64.zip 免安装版
  <输出目录>/SHA256SUMS.txt                 校验和`);
}

const args = process.argv.slice(2);
if (args.includes("--help") || args.includes("-h")) {
  help();
  process.exit(0);
}
const skipBuild = args.includes("--skip-build");
const autoNsis = args.includes("--download-nsis");
let outDir: string | null = null;
for (let i = 0; i < args.length; i++) {
  if (args[i] === "--out" && i + 1 < args.length) outDir = args[++i];
}

// ---------- 1. 探测 MSVC 工具链 ----------
const msvcVer = pickLatest(VCTOOLS_ROOT, (n) => /^\d+\./.test(n));
const sdkVer = pickLatest(SDK_LIB_ROOT, (n) => /^10\./.test(n));
if (!msvcVer || !sdkVer) {
  console.error("[package] 未找到 MSVC 工具链或 Windows SDK，请检查以下目录：");
  console.error(`  MSVC: ${VCTOOLS_ROOT}`);
  console.error(`  SDK : ${SDK_LIB_ROOT}`);
  console.error(`  探测结果: msvc=${msvcVer ?? "未找到"}, sdk=${sdkVer ?? "未找到"}`);
  process.exit(1);
}

const msvcRoot = join(VCTOOLS_ROOT, msvcVer);
const hostBin = join(msvcRoot, "bin", "Hostx64", "x64");
const libDirs = [
  join(msvcRoot, "lib", "x64"),
  join(SDK_LIB_ROOT, sdkVer, "ucrt", "x64"),
  join(SDK_LIB_ROOT, sdkVer, "um", "x64"),
];
const incDirs = [
  join(msvcRoot, "include"),
  join(SDK_INC_ROOT, sdkVer, "ucrt"),
  join(SDK_INC_ROOT, sdkVer, "um"),
  join(SDK_INC_ROOT, sdkVer, "shared"),
  join(SDK_INC_ROOT, sdkVer, "winrt"),
  join(SDK_INC_ROOT, sdkVer, "cppwinrt"),
];

const env: Record<string, string> = {
  ...(process.env as Record<string, string>),
  DAOZAI_DATA_DIR: DATA_DIR,
  CARGO_HOME,
  RUSTUP_HOME,
  // PATH 前置 MSVC bin（盖过 Git Bash 的 GNU link.exe）与 cargo bin
  PATH: [hostBin, CARGO_BIN, process.env.PATH ?? ""].join(PSEP),
  LIB: libDirs.join(PSEP),
  INCLUDE: incDirs.join(PSEP),
};

mkdirSync(DATA_DIR, { recursive: true });
console.log(`[package] 工具链: MSVC ${msvcVer} / Windows SDK ${sdkVer}`);
console.log(`[package] 数据目录: ${DATA_DIR}`);

// ---------- 2. 定位 NSIS 编译器 ----------
/** 在某个根目录下递归找 makensis.exe，返回版本（目录名）最大的那个 */
function findNsisUnder(root: string): string | null {
  if (!existsSync(root)) return null;
  const found: string[] = [];
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, entry.name);
      if (entry.isFile() && entry.name.toLowerCase() === "makensis.exe") found.push(full);
      else if (entry.isDirectory() && entry.name.toLowerCase() !== "bin") walk(full);
    }
  };
  walk(root);
  found.sort();
  return found.length ? found[found.length - 1] : null;
}

function findNsis(): string | null {
  // 先扫描常见根目录（含便携版 nsis-portable），取版本号最大的编译器
  const found = NSIS_ROOTS.map(findNsisUnder).filter((p): p is string => !!p);
  if (found.length) {
    found.sort();
    return found[found.length - 1];
  }
  // 再从 PATH 里找
  const where = Bun.spawnSync({
    cmd: ["where.exe", "makensis.exe"],
    stdout: "pipe",
    stderr: "ignore",
    env,
  });
  if (where.exitCode === 0) {
    const path = where.stdout.toString().split(/\r?\n/).map((s) => s.trim()).find(Boolean);
    if (path && existsSync(path)) return path;
  }
  return null;
}

let nsis = findNsis();
if (!nsis && autoNsis) {
  console.log(`[package] 未找到 NSIS，下载到 ${NSIS_CACHE} ...`);
  mkdirSync(NSIS_CACHE, { recursive: true });
  const dl = Bun.spawnSync({
    cmd: [
      "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
      "-File", join(ROOT, "scripts", "get-nsis.ps1"),
      "-Directory", NSIS_CACHE,
    ],
    cwd: ROOT,
    env,
    stdout: "inherit",
    stderr: "inherit",
  });
  if (dl.exitCode !== 0) {
    console.error(`[package] NSIS 下载失败，退出码 ${dl.exitCode}`);
    process.exit(dl.exitCode ?? 1);
  }
  nsis = findNsis();
}
if (!nsis) {
  console.error("[package] 未找到 NSIS 编译器。请安装 NSIS、设置 NSIS_HOME，或加 --download-nsis 自动下载。");
  process.exit(1);
}
console.log(`[package] NSIS: ${nsis}`);

// ---------- 3. 为 NSIS 准备纯 ASCII 的项目路径 ----------
// NSIS 3.x 对非 ASCII 的 /DPROJECT_DIR 会按 GBK 误读，导致 setup.nsi 里的中文变成乱码。
// 若项目路径含中文，创建一个临时 ASCII junction 指向项目根，全程用映射路径调用打包脚本。
const ASCII_LINK = "D:\\tmp\\daozai-build-src";
const containsNonAscii = /[^\x20-\x7e]/.test(ROOT);

function removeJunction(link: string) {
  // rmdirSync（非递归）只删除链接本身，不会删除目标目录内容。
  try {
    rmdirSync(link);
  } catch {
    /* 链接不存在时忽略 */
  }
}

let buildRoot = ROOT;
if (containsNonAscii) {
  removeJunction(ASCII_LINK);
  try {
    symlinkSync(ROOT, ASCII_LINK, "junction");
  } catch (e) {
    console.error("[package] 创建 ASCII junction 失败:", e);
    process.exit(1);
  }
  buildRoot = ASCII_LINK;
  console.log(`[package] ASCII 路径映射: ${ASCII_LINK} -> ${ROOT}`);
}

// ---------- 4. 生成带 UTF-8 BOM 的 setup.nsi 临时副本 ----------
// NSIS 3.x 对无 BOM 的 UTF-8 脚本按 GBK 误读，第 27 行中文版权声明会报 Bad text encoding。
// 副本放在纯 ASCII 的临时目录，内容里的 ${PROJECT_DIR} 仍指向 junction 映射，路径保持一致。
const NSIS_WORK = "D:\\tmp\\daozai-nsis-work";
mkdirSync(NSIS_WORK, { recursive: true });
const setupCopy = join(NSIS_WORK, "setup.nsi");
const setupSrc = readFileSync(join(buildRoot, "installer", "setup.nsi"));
const hasBom = setupSrc.length >= 3 && setupSrc[0] === 0xef && setupSrc[1] === 0xbb && setupSrc[2] === 0xbf;
writeFileSync(setupCopy, hasBom ? setupSrc : Buffer.concat([Buffer.from([0xef, 0xbb, 0xbf]), setupSrc]));

// ---------- 5. 调用已验证的 package.ps1 ----------
const psArgs = [
  "-NoProfile", "-ExecutionPolicy", "Bypass",
  "-File", join(buildRoot, "scripts", "package.ps1"),
  "-NsisCompiler", nsis,
  "-SetupScript", setupCopy,
];
if (skipBuild) psArgs.push("-SkipBuild");
if (outDir) psArgs.push("-OutputDirectory", outDir);

console.log("[package] 开始打包（详见下方打包脚本输出）...");
let code = 0;
try {
  const result = Bun.spawnSync({
    cmd: ["powershell.exe", ...psArgs],
    cwd: buildRoot,
    env,
    stdout: "inherit",
    stderr: "inherit",
  });
  code = result.exitCode ?? 1;
} finally {
  // 无论成功失败都清理临时产物：junction 与 BOM 副本。
  if (containsNonAscii) removeJunction(ASCII_LINK);
  try { unlinkSync(setupCopy); } catch { /* 不存在时忽略 */ }
}
if (code !== 0) {
  console.error(`[package] 打包失败，退出码 ${code}`);
  process.exit(code);
}
console.log(`[package] 打包完成，输出目录: ${outDir ?? join(ROOT, "dist")}`);
