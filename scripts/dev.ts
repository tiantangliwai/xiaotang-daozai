/**
 * 岛仔 dev 环境一键启动器（由 bun 驱动）
 *
 *   bun dev              # 增量编译 -> 启动桌宠（前台，Ctrl+C 退出）
 *   bun run dev          # 同上
 *   bun run build        # 只编译，不启动
 *   bun run start        # 跳过编译，直接启动已有产物
 *   bun run dev -- --no-build   # 跳过编译，直接启动
 *
 * 内置内容：
 *   - DAOZAI_DATA_DIR = D:\tmp\daozai-testdata（测试数据隔离，不碰正式数据）
 *   - MSVC 工具链 + Windows SDK 的 PATH / LIB / INCLUDE 自动探测与注入
 *   - CARGO_HOME / RUSTUP_HOME / 清华 crates.io 镜像（跟安装时一致）
 *
 * 工具链版本自动探测，升级 VS / SDK 后无需改本文件。
 */

import { existsSync, mkdirSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";

// ---------- 内置配置（按需修改这里） ----------
const DATA_DIR = "D:\\tmp\\daozai-testdata";
const CARGO_HOME = "D:\\tool\\sdk\\cargo";
const RUSTUP_HOME = "D:\\tool\\sdk\\rustup";
const CARGO_BIN = join(CARGO_HOME, "bin");

const VCTOOLS_ROOT = "D:\\tool\\vctools\\VC\\Tools\\MSVC";
const SDK_LIB_ROOT = "C:\\Program Files (x86)\\Windows Kits\\10\\Lib";
const SDK_INC_ROOT = "C:\\Program Files (x86)\\Windows Kits\\10\\Include";
// ---------------------------------------------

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

const msvcVer = pickLatest(VCTOOLS_ROOT, (n) => /^\d+\./.test(n));
const sdkVer = pickLatest(SDK_LIB_ROOT, (n) => /^10\./.test(n));

if (!msvcVer || !sdkVer) {
  console.error("[dev] 未找到 MSVC 工具链或 Windows SDK，请检查以下目录：");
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

// PATH 前置 MSVC bin（盖过 Git Bash 的 GNU link.exe）与 cargo bin
const env: Record<string, string> = {
  ...(process.env as Record<string, string>),
  DAOZAI_DATA_DIR: DATA_DIR,
  CARGO_HOME,
  RUSTUP_HOME,
  CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? "2",
  PATH: [hostBin, CARGO_BIN, process.env.PATH ?? ""].join(PSEP),
  LIB: libDirs.join(PSEP),
  INCLUDE: incDirs.join(PSEP),
};

// 确保数据目录存在
mkdirSync(DATA_DIR, { recursive: true });

const exe = join(ROOT, "target", "debug", "daozai.exe");
const args = process.argv.slice(2);
const buildOnly = args.includes("--build-only"); // 只编译
const noBuild = args.includes("--no-build"); // 跳过编译，直接启动

console.log(`[dev] 工具链: MSVC ${msvcVer} / Windows SDK ${sdkVer}`);
console.log(`[dev] 数据目录: ${DATA_DIR}`);

// ---------- 编译 ----------
if (!noBuild) {
  console.log("[dev] 编译 daozai (debug, 增量)...");
  const build = Bun.spawnSync({
    cmd: ["cargo", "build", "--locked", "--bin", "daozai"],
    cwd: ROOT,
    env,
    stdout: "inherit",
    stderr: "inherit",
  });
  if (build.exitCode !== 0) {
    console.error(`[dev] 编译失败，退出码 ${build.exitCode}`);
    process.exit(build.exitCode ?? 1);
  }
  console.log("[dev] 编译完成");
}

if (buildOnly) {
  console.log("[dev] --build-only：仅编译，已退出");
  process.exit(0);
}

// ---------- 启动 ----------
if (!existsSync(exe)) {
  console.error(`[dev] 找不到产物: ${exe}，请先运行 bun run build`);
  process.exit(1);
}

console.log(`[dev] 启动桌宠: ${exe}`);
console.log("[dev] 前台运行中，按 Ctrl+C 退出");

const app = Bun.spawn({
  cmd: [exe],
  cwd: ROOT,
  env,
  stdout: "inherit",
  stderr: "inherit",
  stdin: "inherit",
});

const code = await app.exited;
process.exit(code);
