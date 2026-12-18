(() => {
  const html = document.documentElement;
  let lang = 'zh';
  let currentView = 'graph';
  let currentFlow = 'adopt';
  let currentCli = 'adopt';
  let currentCut = '24';

  const THEME_NAMES = {
    zh: { default: '默认', 'forest-ink': '林墨', dusk: '暮色', wanqing: '晚晴' },
    en: { default: 'Default', 'forest-ink': 'Forest Ink', dusk: 'Dusk', wanqing: 'Wanqing' },
  };

  const SHOTS = {
    graph: {
      light: './assets/v2-graph-light.webp',
      dark: './assets/v2-graph-dark.webp',
      zh: '以彩色贝塞尔连线直观展示每个 Skill 与本机 Agent 的映射关系，支持焦点过滤与逐项开关。',
      en: 'Color-coded Bezier connections map every library skill to your local AI agents with instant focus and toggles.',
    },
    library: {
      light: './assets/v2-lib-light.webp',
      dark: './assets/v2-lib-dark.webp',
      zh: '统一真相源资产库：支持网格/列表双视图，点击任意卡片在右侧检查器逐客户端一键启用。',
      en: 'Your single source of truth: switch between grid and list views and toggle per-client projections in the inspector.',
    },
    adopt: {
      light: './assets/v2-adopt-modal.webp',
      dark: './assets/v2-adopt-modal.webp',
      zh: '批量收拢预览（dry-run）：先完整展示去重与备份计划，确认后再安全移入 ~/.heron/skills/。',
      en: 'Dry-run batch adoption modal: review deduplication and backup plans before moving anything into ~/.heron/skills/.',
    },
    market: {
      light: './assets/v2-market-light.webp',
      dark: './assets/v2-market-light.webp',
      zh: '6 大内置市场一框直搜，支持粘贴任意 GitHub / GitLab / ModelScope 仓库链接一键安装。',
      en: 'Search 6 built-in marketplaces from one bar, or paste any GitHub, GitLab, or ModelScope repository URL.',
    },
    search: {
      light: './assets/v2-search-light.webp',
      dark: './assets/v2-search-light.webp',
      zh: '全局 ⌘K / Ctrl+K 快捷搜索面板，瞬间定位已纳管 Skill 与磁盘待收拢目录。',
      en: 'Global ⌘K / Ctrl+K command palette to locate managed skills and unmanaged folders instantly.',
    },
    fav: {
      light: './assets/v2-fav-light.webp',
      dark: './assets/v2-fav-dark.webp',
      zh: '个人 Skill 收藏夹：收藏优质 Git 仓库与市场条目，一键选择多个目标 Agent 同步安装。',
      en: 'Personal bookmark vault: save Git repositories and marketplace picks, then install to multiple agents at once.',
    },
    settings: {
      light: './assets/v2-settings-light.webp',
      dark: './assets/v2-settings-dark.webp',
      zh: '原生 macOS 分区设置：内置 4 套主题、浅深色模式、回收站预览还原与 minisign 应用内更新。',
      en: 'Native macOS sectioned settings: 4 themes, light/dark modes, recycle bin preview & restore, and verified updates.',
    },
  };

  const FLOWS = {
    adopt: {
      cmd: 'heron adopt --all --dry-run',
      l: ['l1', 'l2'],
      r: [],
      a1: true,
      a2: false,
      core: {
        zh: '先全量备份至安全网，Blake3 哈希自动去重，每个 Skill 独立 Git 仓库管理版本。',
        en: 'Backs up everything first, deduplicates via Blake3 hashes, and stores each skill as its own Git repo.',
      },
      summary: {
        zh: '收拢后原路径保持不变，原地转换为指向唯一真实源的受管链接，绝不静默覆盖既有文件。',
        en: 'Original paths stay intact and become managed links pointing back to the single source of truth.',
      },
    },
    project: {
      cmd: 'heron project code-review --on claude',
      l: [],
      r: ['r1', 'r2', 'r3'],
      a1: false,
      a2: true,
      core: {
        zh: '从 ~/.heron/skills/ 按需单向投影到显式指定的客户端与项目落点，并校验真实可见性。',
        en: 'Unidirectionally projects from ~/.heron/skills/ to explicitly chosen clients and verifies real visibility.',
      },
      summary: {
        zh: '支持 symlink / junction / pointer / copy 四种模式，并写入 .heron-projection.json 防重复识别。',
        en: 'Supports symlink, junction, pointer, and copy modes—stamped with .heron-projection.json to prevent re-adoption.',
      },
    },
    upgrade: {
      cmd: 'heron upgrade --all --dry-run',
      l: ['l3'],
      r: ['r1'],
      a1: true,
      a2: true,
      core: {
        zh: '通过 git merge-tree --write-tree 在隔离树完成三方合并：保留上游新特性与你的本地改动。',
        en: 'Runs in-memory three-way merges via git merge-tree: keeps upstream improvements and your local edits.',
      },
      summary: {
        zh: '升级后自动打 v* 版本标签，所有受管软链即时生效；随时支持 heron rollback 一键回滚。',
        en: 'Tags every release automatically so all symlinked agents stay in sync—with one-command heron rollback.',
      },
    },
  };

  const CLI_SNIPPETS = {
    adopt: {
      raw: 'heron scan\nheron detected\nheron adopt --all --dry-run\nheron adopt --all',
      html: `<span class="cm"># 1. 扫描本机 13 款客户端与工作区</span>\n<span class="pr">$</span> heron scan\n\n<span class="cm"># 2. 查看散落未纳管的 Skill</span>\n<span class="pr">$</span> heron detected\n\n<span class="cm"># 3. 预览收拢计划并一键安全收编（先备份、再去重）</span>\n<span class="pr">$</span> heron adopt --all --dry-run\n<span class="pr">$</span> heron adopt --all`,
      htmlEn: `<span class="cm"># 1. Scan 13 AI clients and workspace roots</span>\n<span class="pr">$</span> heron scan\n\n<span class="cm"># 2. Inspect unmanaged skills on disk</span>\n<span class="pr">$</span> heron detected\n\n<span class="cm"># 3. Preview and safely adopt (backup first, Blake3 dedupe)</span>\n<span class="pr">$</span> heron adopt --all --dry-run\n<span class="pr">$</span> heron adopt --all`,
    },
    upgrade: {
      raw: 'heron outdated\nheron upgrade code-review\nheron rollback code-review --to v1.2',
      html: `<span class="cm"># 1. 检查已纳管 Skill 是否有上游更新</span>\n<span class="pr">$</span> heron outdated\n\n<span class="cm"># 2. 基于 git merge-tree 执行三方合并升级（保留本地定制）</span>\n<span class="pr">$</span> heron upgrade code-review\n\n<span class="cm"># 3. 随时回滚到任意历史版本标签</span>\n<span class="pr">$</span> heron rollback code-review --to v1.2`,
      htmlEn: `<span class="cm"># 1. Check managed skills against upstream commits</span>\n<span class="pr">$</span> heron outdated\n\n<span class="cm"># 2. Upgrade via three-way git merge-tree (keeps local edits)</span>\n<span class="pr">$</span> heron upgrade code-review\n\n<span class="cm"># 3. Roll back to any version tag anytime</span>\n<span class="pr">$</span> heron rollback code-review --to v1.2`,
    },
    lock: {
      raw: 'heron lock export\nheron lock diff --file heron.lock\nheron lock apply --file heron.lock',
      html: `<span class="cm"># 1. 在项目根目录导出可移植锁文件（不含绝对路径）</span>\n<span class="pr">$</span> heron lock export\n\n<span class="cm"># 2. 校验当前环境与团队锁文件的漂移差异</span>\n<span class="pr">$</span> heron lock diff --file heron.lock\n\n<span class="cm"># 3. 新成员一行命令复现一致的 Skill 环境</span>\n<span class="pr">$</span> heron lock apply --file heron.lock`,
      htmlEn: `<span class="cm"># 1. Export a portable lockfile (no absolute paths)</span>\n<span class="pr">$</span> heron lock export\n\n<span class="cm"># 2. Inspect drift against the team lockfile</span>\n<span class="pr">$</span> heron lock diff --file heron.lock\n\n<span class="cm"># 3. Reproduce the exact team setup in one command</span>\n<span class="pr">$</span> heron lock apply --file heron.lock`,
    },
  };

  const I18N = {
    en: {
      'brand.name': 'Heron',
      'nav.video': 'Film',
      'nav.topology': 'Topology',
      'nav.features': 'Features',
      'nav.clients': '13 Clients',
      'nav.downloadLink': 'CLI & Download',
      'nav.cta': 'Download',
      'hero.badge': 'v0.2.1 Released · Rust + Tauri 2 · macOS / Windows / Linux',
      'hero.title': 'One Source of Truth<br />for <span class="title-mark">Every</span> Agent Skill',
      'hero.lead': 'Scan <strong>13 AI coding clients</strong> &amp; custom agents, consolidate into a single Git-versioned store at <code>~/.heron/skills/</code>, project via the <strong>Relationship Graph</strong>, and upgrade safely with 3-way merges.',
      'hero.ctaPrimary': 'Download v0.2.1',
      'hero.ctaVideo': '▶ Watch 24s Film',
      'common.copy': 'Copy',
      'metrics.v1': '1 Store',
      'metrics.l1': 'Per-Skill Isolated Git Repo',
      'metrics.l2': 'Built-in AI Clients + Custom Agents',
      'metrics.v3': '6 Markets',
      'metrics.l3': 'Unified Search, Favourites & Git',
      'metrics.l4': 'Native Tauri 2 Binary · Zero Deps',
      'tabs.graph': 'Relationship Graph',
      'tabs.library': 'Public Library',
      'tabs.adopt': 'Batch Adopt',
      'tabs.market': 'Discover & Install',
      'tabs.search': '⌘K Search',
      'tabs.fav': 'Favourites',
      'tabs.settings': 'Settings & Themes',
      'showcase.note': 'Real v0.2.0 screenshots · Adapts to Light / Dark',
      'video.title': '24s Quick Cut, 48s Full Tour',
      'video.desc': 'Watch Heron turn scattered hidden folders into one versioned source of truth—with live Relationship Graph, 6-market install, and 3-way merge.',
      'video.cut24': '24s Compact',
      'video.cut48': '48s Full Tour',
      'video.coverLand': 'Cover 4:3',
      'video.coverPort': 'Cover 3:4',
      'video.allCuts': 'All HD Cuts (incl. 9:16) ↗',
      'topo.title': 'One Source, Many Targets: See What Happens on Disk',
      'topo.desc': 'Switch between Adopt, Project, and Upgrade to trace how scattered folders flow into your Git store and out to 13 AI clients.',
      'topo.tab1': '01 Adopt',
      'topo.tab2': '02 Project',
      'topo.tab3': '03 Upgrade',
      'topo.leftLabel': 'Scattered Sources / Upstream',
      'topo.l1Tag': 'Unmanaged',
      'topo.l2Tag': 'Duplicates',
      'topo.l3Name': 'GitHub · 6 Markets',
      'topo.l3Tag': 'Upstream',
      'topo.hubTitle': 'Heron Single Source of Truth',
      'topo.rightLabel': 'On-Demand Projection · 13 Clients',
      'topo.r2Name': 'Windows Targets',
      'feat.title': 'Built for Real Multi-Agent Workflows',
      'feat.f1Title': 'Relationship Graph: See Which Agent Uses Which Skill',
      'feat.f1Desc': 'Your versioned library on the left, auto-detected local agents on the right (including unknown folder discovery and custom agents). Click any node to focus its links and toggle Symlink / Copy per agent.',
      'feat.f1p1': 'Native macOS-style 3-pane layout with resizable sidebar and inspector',
      'feat.f1p2': 'Honest visibility verification: visible / not scanned / shadowed / restart / broken',
      'feat.f1p3': 'Stamps <code>.heron-projection.json</code> so projected copies are never re-flagged',
      'feat.f2Title': 'Three-Way Git Merge: Never Lose Local Prompt Edits',
      'feat.f2Desc': 'Every managed skill is an isolated Git repo (main + upstream + v* tags). Upgrades run <code>git merge-tree --write-tree</code> in memory without dirtying your workspace, with visual conflict resolution and <code>heron rollback</code>.',
      'feat.f2p1': 'v0.2.0 cancellable background update checks streaming live progress',
      'feat.f2p2': 'Portable <code>heron.lock</code> (zero absolute paths) for one-command team sync',
      'feat.f2p3': 'Recycle bin with <code>SKILL.md</code> preview and single or batch restore',
      'feat.f3Title': '6 Marketplaces in One Box & Instant ⌘K Search',
      'feat.f3Desc': 'Integrates skills.sh, ClawHub, Qoder, SkillHub, ModelScope, and SkillsMP with honest capability tiers—plus direct installs from any GitHub/GitLab monorepo subpath.',
      'feat.f3p1': 'Global <code>⌘K</code> / <code>Ctrl+K</code> palette across managed and unmanaged skills',
      'feat.f3p2': 'Batch adopt modal with full <code>dry-run</code> plan preview before applying',
      'feat.f3p3': 'Backup-first safety contract: refuses silent overwrites (<code>E_NOT_MANAGED</code>)',
      'clients.title': '13 Built-in AI Clients + Custom Agents, 4 Projection Modes',
      'clients.desc': 'Detects installed tools honestly via composite signals without faking active status—plus one-click onboarding for unknown directories.',
      'clients.custom': '+ Custom Agent',
      'modes.m1': 'Default on macOS/Linux. Zero extra disk space; edits sync everywhere instantly.',
      'modes.m2': 'Default on Windows. Safe cross-directory links without requiring admin privileges.',
      'modes.m3': 'Lightweight proxy SKILL.md for clients that only scan regular markdown files.',
      'modes.m4': 'Managed fallback copy with drift detection (E_DRIFTED)—never silently overwrites.',
      'dl.title': 'Isomorphic GUI & CLI, MIT Open Source',
      'dl.desc': 'Every CLI command supports <code>--json</code> and <code>--data-dir</code> isolation; the desktop app includes minisign-verified in-app updates.',
      'cli.t1': 'Quick Adopt',
      'cli.t2': '3-Way Upgrade',
      'cli.t3': 'Team Lockfile',
      'dl.menuTitle': 'Choose platform',
      'dl.allReleases': 'All releases & checksums (GitHub Releases) ↗',
      'dl.currentOs': 'Your OS',
      'dl.macArm': 'Apple Silicon →',
      'dl.macIntel': 'Intel x64 →',
      'dl.macReq': 'Apple Silicon & Intel · macOS 12+',
      'dl.winReq': 'Windows 10 1803+ · Built-in WebView2',
      'dl.linuxReq': 'x64 · WebKitGTK 4.1 & GTK 3',
      'dl.btnDirect': 'Download Now →',
      'dl.btn': 'Download on Releases →',
      'dl.note': 'Prerequisite: <strong>Git 2.38+</strong>. On first launch, right-click → Open on macOS or click "More info → Run anyway" on Windows. All in-app updates are cryptographically verified via <strong>minisign</strong> (<a href="https://github.com/v5note/heron/blob/main/docs/SIGNING.md" target="_blank" rel="noopener">Signing Docs</a>).',
      'footer.sub': 'MIT Open Source · One Git-versioned source of truth for Agent Skills',
    },
  };

  // Snapshot original Chinese strings
  const ZH_TEXT = {};
  const ZH_HTML = {};
  document.querySelectorAll('[data-i18n]').forEach((el) => {
    ZH_TEXT[el.dataset.i18n] = el.textContent;
  });
  document.querySelectorAll('[data-i18n-html]').forEach((el) => {
    ZH_HTML[el.dataset.i18nHtml] = el.innerHTML;
  });

  function showToast(msg) {
    const t = document.getElementById('toast');
    t.textContent = msg;
    t.classList.add('show');
    clearTimeout(t._tid);
    t._tid = setTimeout(() => t.classList.remove('show'), 2100);
  }

  function copyText(text) {
    navigator.clipboard.writeText(text).then(() => {
      showToast(lang === 'zh' ? '已复制到剪贴板' : 'Copied to clipboard');
    });
  }

  function updateShowcase() {
    const mode = html.getAttribute('data-color-mode') || 'light';
    const theme = html.getAttribute('data-theme') || 'default';
    const shot = SHOTS[currentView];
    document.getElementById('shotImg').src = mode === 'dark' ? shot.dark : shot.light;
    document.getElementById('shotDesc').textContent = shot[lang];
    const modeLabel = lang === 'zh' ? (mode === 'dark' ? '深色' : '浅色') : (mode === 'dark' ? 'Dark' : 'Light');
    document.getElementById('shotThemeLabel').textContent = `${THEME_NAMES[lang][theme]} · ${modeLabel}`;

    // Update theme-aware feature screenshots
    document.querySelectorAll('.theme-shot').forEach((img) => {
      img.src = mode === 'dark' ? img.dataset.dark : img.dataset.light;
    });

    // Update mode toggle button text
    const modeBtn = document.getElementById('modeToggle');
    modeBtn.textContent = lang === 'zh'
      ? (mode === 'dark' ? '浅色' : '深色')
      : (mode === 'dark' ? 'Light' : 'Dark');
  }

  function updateFlow() {
    const f = FLOWS[currentFlow];
    document.querySelectorAll('.topo-node').forEach((n) => n.classList.remove('lit'));
    [...f.l, ...f.r].forEach((id) => document.getElementById(id)?.classList.add('lit'));
    document.getElementById('arr1').classList.toggle('active', f.a1);
    document.getElementById('arr2').classList.toggle('active', f.a2);
    const cmdBtn = document.getElementById('flowCmd');
    cmdBtn.textContent = `$ ${f.cmd}`;
    cmdBtn.dataset.copy = f.cmd;
    document.getElementById('coreDesc').textContent = f.core[lang];
    document.getElementById('flowSummary').textContent = f.summary[lang];
  }

  function updateCli() {
    const s = CLI_SNIPPETS[currentCli];
    document.getElementById('cliBody').innerHTML = lang === 'zh' ? s.html : s.htmlEn;
  }

  function updateVideoNote() {
    const cap = document.getElementById('videoCaption');
    if (currentCut === '24') {
      cap.textContent = lang === 'zh'
        ? '24 秒快节奏精华版：收拢 → 关系星图 → 13 款客户端开关 → 公共库 → ⌘K 秒搜 → 市场分发 → 4 套主题。'
        : '24s fast-paced cut: Adopt → Relationship Graph → 13 Client Toggles → Library → ⌘K Search → Markets → 4 Themes.';
    } else {
      cap.textContent = lang === 'zh'
        ? '48 秒舒缓详述版：完整呈现本机扫描、dry-run 收拢预览、关系星图、三方合并升级与 heron.lock 团队复现。'
        : '48s full tour: On-device scan, dry-run adopt preview, Relationship Graph, 3-way Git merge & heron.lock team sync.';
    }
  }

  function applyLang() {
    html.lang = lang === 'zh' ? 'zh-CN' : 'en';
    document.getElementById('langToggle').textContent = lang === 'zh' ? 'EN' : '中';
    document.querySelectorAll('[data-i18n]').forEach((el) => {
      const k = el.dataset.i18n;
      el.textContent = lang === 'zh' ? ZH_TEXT[k] : (I18N.en[k] || ZH_TEXT[k]);
    });
    document.querySelectorAll('[data-i18n-html]').forEach((el) => {
      const k = el.dataset.i18nHtml;
      el.innerHTML = lang === 'zh' ? ZH_HTML[k] : (I18N.en[k] || ZH_HTML[k]);
    });
    updateShowcase();
    updateFlow();
    updateCli();
    updateVideoNote();
    updateDownloadUI();
  }

  // Event listeners
  document.getElementById('paletteDots').addEventListener('click', (e) => {
    const btn = e.target.closest('.p-dot');
    if (!btn) return;
    document.querySelectorAll('.p-dot').forEach((d) => d.classList.remove('active'));
    btn.classList.add('active');
    html.setAttribute('data-theme', btn.dataset.theme);
    updateShowcase();
  });

  document.getElementById('modeToggle').addEventListener('click', () => {
    const next = html.getAttribute('data-color-mode') === 'dark' ? 'light' : 'dark';
    html.setAttribute('data-color-mode', next);
    updateShowcase();
  });

  document.getElementById('langToggle').addEventListener('click', () => {
    lang = lang === 'zh' ? 'en' : 'zh';
    applyLang();
  });

  document.getElementById('viewTabs').addEventListener('click', (e) => {
    const btn = e.target.closest('.tab-pill');
    if (!btn) return;
    document.querySelectorAll('.tab-pill').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    currentView = btn.dataset.view;
    updateShowcase();
  });

  document.getElementById('videoSwitch').addEventListener('click', (e) => {
    const btn = e.target.closest('.seg-btn');
    if (!btn || btn.dataset.cut === currentCut) return;
    document.querySelectorAll('#videoSwitch .seg-btn').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    currentCut = btn.dataset.cut;
    const video = document.getElementById('promoVideo');
    const src = document.getElementById('promoSource');
    src.src = currentCut === '24' ? './assets/promo-24s.mp4' : './assets/promo-48s.mp4';
    video.load();
    updateVideoNote();
  });

  document.getElementById('flowSwitch').addEventListener('click', (e) => {
    const btn = e.target.closest('.seg-btn');
    if (!btn) return;
    document.querySelectorAll('#flowSwitch .seg-btn').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    currentFlow = btn.dataset.mode;
    updateFlow();
  });

  document.getElementById('cliTabs').addEventListener('click', (e) => {
    const btn = e.target.closest('.t-tab');
    if (!btn) return;
    document.querySelectorAll('.t-tab').forEach((b) => b.classList.remove('active'));
    btn.classList.add('active');
    currentCli = btn.dataset.cli;
    updateCli();
  });

  document.getElementById('copyCliBtn').addEventListener('click', () => {
    copyText(CLI_SNIPPETS[currentCli].raw);
  });

  document.querySelectorAll('.copy-btn').forEach((btn) => {
    btn.addEventListener('click', () => copyText(btn.dataset.copy));
  });

  // Smart Platform Download (Kingfisher Release API)
  const KF_DOWNLOAD_BASE = 'https://kingfisher-api.v5ai.xin/v1/releases/heron/download/latest';
  const KF_QS = '';
  const KF_PREFER_UNIVERSAL = false;
  const KF_PLATFORMS = [
    {
      id: 'darwin-aarch64',
      group: 'darwin',
      zhName: 'macOS Apple Silicon',
      enName: 'macOS Apple Silicon',
      zhBtn: '下载 Heron (macOS Apple Silicon)',
      enBtn: 'Download Heron (macOS Apple Silicon)',
      sub: 'Apple M1–M4 · .dmg',
    },
    {
      id: 'darwin-x86_64',
      group: 'darwin',
      zhName: 'macOS Intel',
      enName: 'macOS Intel',
      zhBtn: '下载 Heron (macOS Intel)',
      enBtn: 'Download Heron (macOS Intel)',
      sub: 'Intel x64 · .dmg',
    },
    {
      id: 'windows-x86_64',
      group: 'windows',
      zhName: 'Windows x64',
      enName: 'Windows x64',
      zhBtn: '下载 Heron (Windows x64)',
      enBtn: 'Download Heron (Windows x64)',
      sub: 'Windows 10/11 · setup.exe',
    },
    {
      id: 'linux-x86_64',
      group: 'linux',
      zhName: 'Linux x64',
      enName: 'Linux x64',
      zhBtn: '下载 Heron (Linux x64)',
      enBtn: 'Download Heron (Linux x64)',
      sub: 'x86_64 · AppImage',
    },
  ];
  const KF_PLATFORM_MAP = Object.fromEntries(KF_PLATFORMS.map((p) => [p.id, p]));
  let detectedPlatform = null;
  let selectedPlatform = 'darwin-aarch64';

  function platformUrl(id) {
    return `${KF_DOWNLOAD_BASE}/${id}${KF_QS}`;
  }

  async function detectPlatform() {
    if (navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
      try {
        const info = await navigator.userAgentData.getHighEntropyValues(['platform', 'architecture']);
        const p = (info.platform || '').toLowerCase();
        const a = (info.architecture || '').toLowerCase();
        if (p.includes('mac')) {
          return KF_PREFER_UNIVERSAL ? 'darwin-universal' : (a === 'arm' ? 'darwin-aarch64' : 'darwin-x86_64');
        }
        if (p.includes('win')) return 'windows-x86_64';
        if (p.includes('linux')) return 'linux-x86_64';
      } catch {}
    }
    const ua = navigator.userAgent.toLowerCase();
    if (ua.includes('android') || ua.includes('iphone') || ua.includes('ipad')) return null;
    if (ua.includes('mac os x') || ua.includes('macintosh')) {
      return KF_PREFER_UNIVERSAL ? 'darwin-universal' : 'darwin-aarch64';
    }
    if (ua.includes('windows')) return 'windows-x86_64';
    if (ua.includes('linux')) return 'linux-x86_64';
    return null;
  }

  function setMenuOpen(open) {
    const split = document.getElementById('kfDownloadSplit');
    const toggle = document.getElementById('kf-download-toggle');
    if (!split || !toggle) return;
    split.classList.toggle('open', open);
    toggle.setAttribute('aria-expanded', String(open));
  }

  function updateDownloadUI() {
    const btn = document.getElementById('kf-download-btn');
    const labelEl = document.getElementById('kf-download-label');
    const toggle = document.getElementById('kf-download-toggle');
    const list = document.getElementById('kf-download-list');
    const current = KF_PLATFORM_MAP[selectedPlatform] || KF_PLATFORMS[0];

    if (btn && current) {
      btn.href = platformUrl(current.id);
    }
    if (labelEl && current) {
      labelEl.textContent = lang === 'zh' ? current.zhBtn : current.enBtn;
    }
    if (toggle) {
      toggle.setAttribute('aria-label', lang === 'zh' ? '选择其他平台版本' : 'Choose another platform');
    }

    if (list) {
      list.innerHTML = '';
      KF_PLATFORMS.forEach((p) => {
        const a = document.createElement('a');
        a.className = `dl-option${p.id === selectedPlatform ? ' active' : ''}`;
        a.href = platformUrl(p.id);
        a.setAttribute('role', 'menuitem');
        a.dataset.platform = p.id;

        const info = document.createElement('span');
        info.className = 'dl-option-info';
        const name = document.createElement('span');
        name.className = 'dl-option-name';
        name.textContent = lang === 'zh' ? p.zhName : p.enName;
        const sub = document.createElement('span');
        sub.className = 'dl-option-sub mono';
        sub.textContent = p.sub;
        info.append(name, sub);

        const meta = document.createElement('span');
        meta.className = 'dl-option-meta';
        if (detectedPlatform && p.id === detectedPlatform) {
          const badge = document.createElement('span');
          badge.className = 'dl-option-badge';
          badge.textContent = lang === 'zh' ? '当前系统' : 'Detected';
          meta.appendChild(badge);
        }
        meta.insertAdjacentHTML(
          'beforeend',
          '<svg class="dl-option-check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="20 6 9 17 4 12" /></svg>'
        );

        a.append(info, meta);
        a.addEventListener('click', () => {
          selectedPlatform = p.id;
          updateDownloadUI();
          setMenuOpen(false);
        });
        list.appendChild(a);
      });
    }

    // Hydrate bottom download cards & highlight detected OS
    document.querySelectorAll('[data-kf-platform]').forEach((el) => {
      const pid = el.dataset.kfPlatform;
      if (pid) el.setAttribute('href', platformUrl(pid));
    });
    const activeGroup = detectedPlatform && KF_PLATFORM_MAP[detectedPlatform]
      ? KF_PLATFORM_MAP[detectedPlatform].group
      : null;
    document.querySelectorAll('.dl-card[data-os-group]').forEach((card) => {
      card.classList.toggle('detected', Boolean(activeGroup && card.dataset.osGroup === activeGroup));
    });
  }

  const dlToggle = document.getElementById('kf-download-toggle');
  if (dlToggle) {
    dlToggle.addEventListener('click', (e) => {
      e.stopPropagation();
      const split = document.getElementById('kfDownloadSplit');
      setMenuOpen(!split.classList.contains('open'));
    });
  }
  document.addEventListener('click', (e) => {
    const split = document.getElementById('kfDownloadSplit');
    if (split && split.classList.contains('open') && !split.contains(e.target)) {
      setMenuOpen(false);
    }
  });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      const split = document.getElementById('kfDownloadSplit');
      if (split && split.classList.contains('open')) {
        setMenuOpen(false);
        dlToggle?.focus();
      }
    }
  });

  // Init
  updateShowcase();
  updateFlow();
  updateCli();
  updateVideoNote();
  updateDownloadUI();
  detectPlatform().then((platform) => {
    if (platform && KF_PLATFORM_MAP[platform]) {
      detectedPlatform = platform;
      selectedPlatform = platform;
      updateDownloadUI();
    }
  });
})();
