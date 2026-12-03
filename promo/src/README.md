# Promo Studio — 通用产品宣传片与封面生成工具

将 **JSON 配置 + 产品截图** 一键渲染为 1080p/竖屏动效宣传片与抖音标准（4:3 / 3:4）封面图。无需剪辑软件，完全开源可复现。

## 环境依赖

- **Python 3.10+**（`playwright`、`numpy`、`pillow`）
- **Google Chrome**（供 Playwright 无头渲染）
- **ffmpeg**（视频封装、音频混流与母带响度处理）

## 目录结构

```text
promo/src/
├── promo_studio.py       # 统一 CLI 入口
├── compose_bgm.py        # 原创无版权 105 BPM 配乐合成器（synthwave / upbeat）
├── templates/
│   ├── cover.html        # 通用封面模板（4:3 1200×900 / 3:4 900×1200）
│   └── video.html        # 通用视频引擎（支持 3 套视觉风格 × 横/竖屏）
└── configs/
    └── heron.json        # Heron 完整配置示例
```

## 快速上手

### 1. 为新产品初始化配置文件

```bash
python3 promo_studio.py init configs/my-app.json
```

编辑 `configs/my-app.json`，替换品牌名称、Logo、截图路径、卖点文案与终端演示命令。

### 2. 生成抖音规范横/竖版封面（1200×900 & 900×1200）

```bash
python3 promo_studio.py cover --config configs/heron.json --out ./dist
```

### 3. 先出关键帧预览（3 秒验收构图与文案）

```bash
python3 promo_studio.py video \
  --config configs/heron.json \
  --style dark-cinema \
  --stills 1.5,5.0,10.0,17.0,23.2 \
  --out ./dist/preview
```

### 4. 渲染完整 1080p / 竖屏宣传片

内置 **3 套视觉风格**（`pastel-island` 柔和灵动岛 / `dark-cinema` 深色发布会 / `kinetic-editorial` 包豪斯动感拼贴）与 **2 首原创无版权配乐**（`synthwave` / `upbeat`），也支持传入任意自定义 `.mp3` / `.wav` / `.mp4` 作为背景音乐：

```bash
# 深色发布会风 + 极夜脉冲配乐（横屏）
python3 promo_studio.py video \
  --config configs/heron.json \
  --style dark-cinema \
  --bgm synthwave \
  --aspect landscape \
  --out ./dist

# 包豪斯动感拼贴风 + 明快放克配乐（同时生成横屏 + 竖屏）
python3 promo_studio.py video \
  --config configs/heron.json \
  --style kinetic-editorial \
  --bgm upbeat \
  --aspect both \
  --out ./dist

# 使用自定义背景音乐（支持 MP3 / WAV / MP4，自动循环裁剪与淡出）
python3 promo_studio.py video \
  --config configs/heron.json \
  --style pastel-island \
  --bgm /path/to/your-music.mp3 \
  --duration 30 \
  --out ./dist
```

### 5. 一键全套生成（封面 + 视频）

```bash
python3 promo_studio.py all --config configs/heron.json --out ./dist
```

### 6. 单独生成无版权原创配乐

```bash
python3 promo_studio.py bgm --style synthwave --duration 24 --out bgm-synthwave.wav
python3 promo_studio.py bgm --style upbeat --duration 24 --out bgm-upbeat.wav
```
