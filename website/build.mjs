#!/usr/bin/env node
/**
 * Heron 官网构建脚本：将 website/ 源文件压缩打包到 website/dist/。
 *
 * 产物（dist/）：
 *   index.html          — 压缩后的 HTML（内联 CSS/JS 也一并压缩）
 *   styles.css          — esbuild 压缩后的样式
 *   main.js             — esbuild 压缩后的脚本
 *   assets/             — 原样复制（drafts/ 为内部草稿，不打入产物）
 *
 * 用法：
 *   npm run build          # 一次性构建
 *   npm run dev            # watch 模式（源文件变更后自动重建）
 */
import { build } from 'esbuild';
import { minify as minifyHtml } from 'html-minifier-terser';
import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, watch, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)));
const dist = join(root, 'dist');

const HTML_OPTS = {
  collapseWhitespace: true,
  removeComments: true,
  minifyCSS: true,
  minifyJS: true,
  removeAttributeQuotes: false, // 保留引号，避免个别浏览器/工具对含空格属性的兼容问题
  keepClosingSlash: true,
};

async function buildHtml() {
  const src = readFileSync(join(root, 'index.html'), 'utf8');
  const out = await minifyHtml(src, HTML_OPTS);
  writeFileSync(join(dist, 'index.html'), out);
  return Buffer.byteLength(out);
}

const STATIC_ROOT_FILES = ['robots.txt', 'sitemap.xml', 'llms.txt', 'site.webmanifest'];

async function buildAssets() {
  // CSS / JS：esbuild 压缩
  await build({
    entryPoints: [join(root, 'styles.css')],
    outfile: join(dist, 'styles.css'),
    minify: true,
    bundle: false,
    logLevel: 'silent',
  });
  await build({
    entryPoints: [join(root, 'main.js')],
    outfile: join(dist, 'main.js'),
    minify: true,
    bundle: false,
    target: ['es2020'],
    logLevel: 'silent',
  });
  // SEO 与站点元数据静态文件：原样复制到 dist 根目录
  for (const f of STATIC_ROOT_FILES) {
    const srcPath = join(root, f);
    if (existsSync(srcPath)) {
      cpSync(srcPath, join(dist, f));
    }
  }
  // 静态资源：原样复制（drafts 为内部设计草稿，不进入部署产物）
  if (existsSync(join(root, 'assets'))) {
    cpSync(join(root, 'assets'), join(dist, 'assets'), { recursive: true });
  }
}

async function runOnce() {
  const t0 = Date.now();
  rmSync(dist, { recursive: true, force: true });
  mkdirSync(dist, { recursive: true });

  await buildHtml();
  await buildAssets();

  const kb = (n) => `${(n / 1024).toFixed(1)} KB`;
  const size = (f) => Buffer.byteLength(readFileSync(join(root, f)));
  const outSize = (f) => Buffer.byteLength(readFileSync(join(dist, f)));
  console.log(`✔ website 构建完成（${Date.now() - t0} ms）→ website/dist/`);
  for (const f of ['index.html', 'styles.css', 'main.js']) {
    console.log(`  ${f.padEnd(10)} : ${kb(size(f))} → ${kb(outSize(f))}`);
  }
}

const watchMode = process.argv.includes('--watch');
if (!watchMode) {
  await runOnce();
} else {
  await runOnce();
  console.log('👀 watch 模式已启动，监听 website/ 下源文件变更…');
  let timer = null;
  const rebuild = async (file) => {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      try {
        await runOnce();
        console.log(`↻ 由变更触发重建：${file}`);
      } catch (err) {
        console.error('✖ 重建失败：', err.message);
      }
    }, 100);
  };
  for (const f of ['index.html', 'styles.css', 'main.js', ...STATIC_ROOT_FILES]) {
    if (existsSync(join(root, f))) {
      watch(join(root, f), { persistent: true }, (event) => rebuild(event));
    }
  }
}
