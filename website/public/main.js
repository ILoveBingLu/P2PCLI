(function () {
  "use strict";

  var REPO = "ILoveBingLu/P2PCLI";
  var BAKED_VERSION = "0.1.20";
  var root = document.documentElement;
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function isZh() { return root.lang.toLowerCase().indexOf("zh") === 0; }
  function bi(zh, en) { return '<span class="zh">' + zh + '</span><span class="en">' + en + "</span>"; }

  /* ---------- 语言与站内文档链接 ---------- */
  function applyLang() {
    var zh = isZh();
    document.querySelectorAll("[data-doc]").forEach(function (a) {
      var id = a.getAttribute("data-doc");
      if (id) a.href = "docs.html?doc=" + encodeURIComponent(id);
    });
    document.title = zh ? "P2PCLI — 点对点远程终端" : "P2PCLI — Peer-to-peer remote terminal";
    renderCli();
  }

  document.getElementById("lang-btn").addEventListener("click", function () {
    root.lang = isZh() ? "en" : "zh-CN";
    try { localStorage.setItem("p2pcli-lang", root.lang); } catch (e) {}
    applyLang();
    term.restart();
  });

  /* ---------- 窗口内工作区标签切换 ---------- */
  document.querySelectorAll(".wtab").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var scene = btn.getAttribute("data-scene");
      document.querySelectorAll(".wtab").forEach(function (b) {
        var on = b === btn;
        b.classList.toggle("is-active", on);
        b.setAttribute("aria-selected", on ? "true" : "false");
      });
      document.querySelectorAll(".work-pane").forEach(function (p) {
        p.classList.toggle("is-active", p.getAttribute("data-pane") === scene);
      });
    });
  });

  /* ---------- iPhone Duo 折叠屏姿态切换 ---------- */
  var duoStage = document.getElementById("duo-stage");
  document.querySelectorAll(".posture-btn").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var p = btn.getAttribute("data-posture");
      duoStage.setAttribute("data-posture", p);
      document.querySelectorAll(".posture-btn").forEach(function (b) {
        var on = b === btn;
        b.classList.toggle("is-active", on);
        b.setAttribute("aria-selected", on ? "true" : "false");
      });
    });
  });

  /* ---------- 首屏终端演示 ---------- */
  var term = (function () {
    var el = document.getElementById("term");
    var sideState = document.getElementById("side-state");
    var sbState = document.getElementById("sb-state");
    var sbDot = document.getElementById("sb-dot");
    var tabDot = document.getElementById("tab-dot");
    var timers = [];
    var PROMPT = '<span class="t-prompt">sam@studio-mac</span> <span class="t-path">~/Projects/api</span> <span class="t-prompt">❯</span> ';

    function script() {
      var zh = isZh();
      return [
        { type: "type", prefix: PROMPT, text: "claude", wait: 480 },
        { type: "line", html: '<span class="t-box"><span class="t-brand">✻</span> <b class="t-user">Claude Code</b>   <span class="t-dim">/Users/sam/Projects/api</span></span>', wait: 600 },
        {
          type: "type",
          prefix: '<span class="t-dim">&gt;</span> ',
          cls: "t-userline",
          text: zh ? "修一下 /login 偶发 500 的问题，再跑一遍测试" : "Fix the intermittent 500 on /login, then run the tests",
          wait: 380
        },
        { type: "state", state: "working", wait: 650 },
        { type: "line", html: '<span class="t-tool">⏺</span> Read(<span class="t-path">src/routes/auth.rs</span>)', wait: 650 },
        { type: "line", html: '<span class="t-tool">⏺</span> Update(<span class="t-path">src/routes/auth.rs</span>)  <span class="t-add">+6</span> <span class="t-del">−2</span>', wait: 350 },
        { type: "line", html: '<span class="t-dim">  ⎿  ' + (zh ? "session 过期时先判空，再取 user_id" : "check for an expired session before reading user_id") + "</span>", wait: 850 },
        { type: "line", html: '<span class="t-tool">⏺</span> Bash(cargo test auth)', wait: 950 },
        { type: "line", html: '<span class="t-dim">  ⎿  </span><span class="t-ok">test result: ok. 14 passed; 0 failed</span>', wait: 750 },
        { type: "line", html: '<span class="t-tool">⏺</span> <span class="t-user">' + (zh ? "修好了：session 过期时没判空。要我提交吗？" : "Fixed: expired sessions weren't null-checked. Want me to commit?") + "</span>", wait: 300 },
        { type: "state", state: "waiting", wait: 5600 },
        { type: "restart" }
      ];
    }

    function later(fn, ms) { timers.push(setTimeout(fn, ms)); }
    function clear() { timers.forEach(clearTimeout); timers = []; }

    function setState(s) {
      if (s === "working") {
        sideState.className = "ss-s";
        sideState.innerHTML = bi("在干活", "Working");
        sbState.innerHTML = bi("在干活", "Working");
        tabDot.className = "dot dot-amber";
        sbDot.className = "dot dot-amber";
      } else if (s === "waiting") {
        sideState.className = "ss-s waiting";
        sideState.innerHTML = bi("等你回复", "Waiting");
        sbState.innerHTML = bi("等你回复", "Waiting");
        tabDot.className = "dot dot-blue";
        sbDot.className = "dot dot-blue";
      } else {
        sideState.className = "ss-s";
        sideState.innerHTML = bi("空闲", "Idle");
        sbState.innerHTML = bi("空闲", "Idle");
        tabDot.className = "dot dot-green";
        sbDot.className = "dot dot-green";
      }
    }

    function cursor() { return '<span class="cursor"></span>'; }

    function run(list, i) {
      if (i >= list.length) return;
      var step = list[i];
      var old = el.querySelector(".cursor");
      if (old) old.remove();

      if (step.type === "restart") { later(start, 0); return; }
      if (step.type === "state") {
        setState(step.state);
        el.insertAdjacentHTML("beforeend", cursor());
        later(function () { run(list, i + 1); }, step.wait);
        return;
      }
      if (step.type === "line") {
        el.insertAdjacentHTML("beforeend", "<div>" + step.html + "</div>" + cursor());
        later(function () { run(list, i + 1); }, step.wait);
        return;
      }
      var line = document.createElement("div");
      if (step.cls) line.className = step.cls;
      line.innerHTML = step.prefix;
      var typed = document.createElement("span");
      if (!step.cls) typed.className = "t-user";
      line.appendChild(typed);
      line.insertAdjacentHTML("beforeend", cursor());
      el.appendChild(line);
      var chars = Array.from(step.text), n = 0;
      (function tick() {
        if (n < chars.length) {
          typed.textContent += chars[n++];
          later(tick, 24 + Math.random() * 40);
        } else {
          later(function () { run(list, i + 1); }, step.wait);
        }
      })();
    }

    function renderStatic() {
      var list = script();
      var html = "";
      list.forEach(function (s) {
        if (s.type === "type") html += '<div class="' + (s.cls || "") + '">' + s.prefix + '<span class="t-user">' + s.text + "</span></div>";
        if (s.type === "line") html += "<div>" + s.html + "</div>";
      });
      el.innerHTML = html;
      setState("waiting");
    }

    function start() {
      clear();
      el.innerHTML = "";
      setState("idle");
      if (reduceMotion) { renderStatic(); return; }
      later(function () { run(script(), 0); }, 700);
    }

    return { restart: start };
  })();

  /* ---------- 命令行 Tab 与复制 ---------- */
  var cliKey = "exec";
  var CLI_SNIPPETS = {
    exec: {
      raw: "p2pcli devices\np2pcli exec mini -- cargo test --quiet",
      zh: '<span class="c"># 查看已配对设备、在线状态和延迟</span>\n<span class="p">❯</span> p2pcli devices\n<span class="o">工作室 Mac mini   </span><span class="g">● 12 ms</span><span class="o">    办公室 PC   </span><span class="g">● 24 ms</span>\n\n<span class="c"># 在对方电脑上直接跑命令，输出和退出码原样返回</span>\n<span class="p">❯</span> p2pcli exec mini -- cargo test --quiet\n<span class="o">test result: </span><span class="g">ok</span><span class="o">. 142 passed; 0 failed</span>\n\n<span class="c"># 输出 JSON 给脚本或本地 AI 读取</span>\n<span class="p">❯</span> p2pcli exec mini --cwd ~/Projects/api --json -- git status -sb',
      en: '<span class="c"># List paired devices, online status and latency</span>\n<span class="p">❯</span> p2pcli devices\n<span class="o">studio-mac   </span><span class="g">● 12 ms</span><span class="o">    office-pc   </span><span class="g">● 24 ms</span>\n\n<span class="c"># Run a command remotely; stdout, stderr and exit code match</span>\n<span class="p">❯</span> p2pcli exec mini -- cargo test --quiet\n<span class="o">test result: </span><span class="g">ok</span><span class="o">. 142 passed; 0 failed</span>\n\n<span class="c"># Structured JSON output for scripts and local AIs</span>\n<span class="p">❯</span> p2pcli exec mini --cwd ~/Projects/api --json -- git status -sb'
    },
    edit: {
      raw: "p2pcli cat mini ~/Projects/api/src/auth.rs -n\np2pcli edit mini ~/Projects/api/src/auth.rs --old 'unwrap()' --new 'unwrap_or_default()'",
      zh: '<span class="c"># 直接读取对方电脑上的文件，不用拉到本地</span>\n<span class="p">❯</span> p2pcli cat mini ~/Projects/api/src/auth.rs -n\n\n<span class="c"># 按原文精确替换，写回前核对远端冲突</span>\n<span class="p">❯</span> p2pcli edit mini ~/Projects/api/src/auth.rs \\\n    --old <span class="s">\'unwrap()\'</span> --new <span class="s">\'unwrap_or_default()\'</span>\n\n<span class="c"># 同样支持 grep / ls / find / mkdir / mv / rm（移到废纸篓）</span>\n<span class="p">❯</span> p2pcli grep mini <span class="s">\'SessionExpired\'</span> ~/Projects/api/src',
      en: '<span class="c"># Read remote files directly without pulling</span>\n<span class="p">❯</span> p2pcli cat mini ~/Projects/api/src/auth.rs -n\n\n<span class="c"># Exact-match edit with remote conflict checking</span>\n<span class="p">❯</span> p2pcli edit mini ~/Projects/api/src/auth.rs \\\n    --old <span class="s">\'unwrap()\'</span> --new <span class="s">\'unwrap_or_default()\'</span>\n\n<span class="c"># Also grep, ls, find, mkdir, mv, and rm (moves to Trash)</span>\n<span class="p">❯</span> p2pcli grep mini <span class="s">\'SessionExpired\'</span> ~/Projects/api/src'
    },
    files: {
      raw: "p2pcli send mini report.pdf ./assets --to ~/inbox\np2pcli pull mini ~/Projects/api/out.log",
      zh: '<span class="c"># 发送文件或文件夹（8 路并发分段 + BLAKE3 校验）</span>\n<span class="p">❯</span> p2pcli send mini report.pdf ./assets --to ~/inbox\n<span class="o">sent 42.6 MiB in 1.4s (8 streams, BLAKE3 verified)</span>\n\n<span class="c"># 拉回对方电脑上的日志到当前目录</span>\n<span class="p">❯</span> p2pcli pull mini ~/Projects/api/out.log\n\n<span class="c"># 查看最近收到的文件</span>\n<span class="p">❯</span> p2pcli inbox',
      en: '<span class="c"># Send files or folders (8 parallel streams + BLAKE3 check)</span>\n<span class="p">❯</span> p2pcli send mini report.pdf ./assets --to ~/inbox\n<span class="o">sent 42.6 MiB in 1.4s (8 streams, BLAKE3 verified)</span>\n\n<span class="c"># Pull logs from the remote machine into current directory</span>\n<span class="p">❯</span> p2pcli pull mini ~/Projects/api/out.log\n\n<span class="c"># Inspect recently received files</span>\n<span class="p">❯</span> p2pcli inbox'
    }
  };

  function renderCli() {
    var item = CLI_SNIPPETS[cliKey];
    document.getElementById("cli-code").innerHTML = isZh() ? item.zh : item.en;
  }

  document.querySelectorAll(".cli-tab").forEach(function (btn) {
    btn.addEventListener("click", function () {
      cliKey = btn.getAttribute("data-cli");
      document.querySelectorAll(".cli-tab").forEach(function (b) {
        b.classList.toggle("is-active", b === btn);
      });
      renderCli();
    });
  });

  document.getElementById("cli-copy").addEventListener("click", function () {
    var btn = this;
    var text = CLI_SNIPPETS[cliKey].raw;
    if (!navigator.clipboard) return;
    navigator.clipboard.writeText(text).then(function () {
      var old = btn.innerHTML;
      btn.innerHTML = '<svg class="i"><use href="#i-check"/></svg>' + bi("已复制", "Copied");
      setTimeout(function () { btn.innerHTML = old; }, 1600);
    }).catch(function () {});
  });

  /* ---------- 下载识别与 GitHub Releases 同步 ---------- */
  var version = BAKED_VERSION;
  var assetUrls = {};
  var platform = null;

  function urlFor(suffix) {
    var name = "P2PCLI_" + version + "_" + suffix;
    return assetUrls[name] || "https://github.com/" + REPO + "/releases/download/v" + version + "/" + name;
  }

  function applyDownloads() {
    document.querySelectorAll(".ver").forEach(function (v) { v.textContent = "v" + version; });
    document.querySelectorAll("[data-asset]").forEach(function (a) {
      a.href = urlFor(a.getAttribute("data-asset"));
    });
    if (!platform) return;

    var btn = document.getElementById("hero-download");
    var label = document.getElementById("hero-download-label");
    if (platform.asset) btn.href = urlFor(platform.asset);
    label.innerHTML = platform.label;

    document.getElementById("hero-meta").innerHTML = bi(
      "全部平台 · " + platform.sub[0],
      "All platforms · " + platform.sub[1]
    );

    document.querySelectorAll(".dl-row").forEach(function (r) {
      r.classList.toggle("current", r.getAttribute("data-os") === platform.os);
    });
    document.querySelectorAll("[data-asset]").forEach(function (a) {
      a.classList.toggle("rec", a.getAttribute("data-asset") === platform.asset);
    });
  }

  function detect() {
    var ua = navigator.userAgent;
    var uad = navigator.userAgentData;
    var high = uad && uad.getHighEntropyValues
      ? uad.getHighEntropyValues(["architecture", "bitness"]).catch(function () { return {}; })
      : Promise.resolve({});

    return high.then(function (h) {
      var arch = (h.architecture || "").toLowerCase();
      if (/Android/i.test(ua)) {
        return { os: "mobile", asset: "android-arm64.apk", label: bi("下载 Android 版", "Download for Android"), sub: ["预览版", "Preview"] };
      }
      if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) {
        return { os: "mobile", asset: null, label: bi("查看 iOS 预览版", "Get iOS preview"), sub: ["需自签", "Unsigned"] };
      }
      if (/Mac/.test(ua)) {
        var intel = arch === "x86";
        return {
          os: "mac",
          asset: intel ? "x64.dmg" : "aarch64.dmg",
          label: bi("下载 macOS 版", "Download for macOS"),
          sub: intel ? ["Intel 芯片", "Intel"] : ["Apple 芯片", "Apple silicon"]
        };
      }
      if (/Win/.test(ua)) {
        var a = "x64-setup.exe", sub = ["64 位", "64-bit"];
        if (arch === "arm") { a = "arm64-setup.exe"; sub = ["ARM64", "ARM64"]; }
        else if (h.bitness === "32" || (!uad && !/Win64|WOW64|x64/.test(ua))) { a = "x86-setup.exe"; sub = ["32 位", "32-bit"]; }
        return { os: "win", asset: a, label: bi("下载 Windows 版", "Download for Windows"), sub: sub };
      }
      if (/Linux|X11/.test(ua)) {
        var arm = arch === "arm" || /aarch64|arm64/i.test(ua);
        return {
          os: "linux",
          asset: arm ? "arm64.AppImage" : "x64.AppImage",
          label: bi("下载 Linux 版", "Download for Linux"),
          sub: arm ? ["ARM64", "ARM64"] : ["x64", "x64"]
        };
      }
      return null;
    });
  }

  function cachedJson(url, key) {
    try {
      var c = JSON.parse(sessionStorage.getItem(key) || "null");
      if (c && Date.now() - c.t < 30 * 60 * 1000) return Promise.resolve(c.d);
    } catch (e) {}
    return fetch(url, { headers: { Accept: "application/vnd.github+json" } })
      .then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); })
      .then(function (d) {
        try { sessionStorage.setItem(key, JSON.stringify({ t: Date.now(), d: d })); } catch (e) {}
        return d;
      });
  }

  applyLang();
  term.restart();
  detect().then(function (p) { platform = p; applyDownloads(); });

  cachedJson("https://api.github.com/repos/" + REPO + "/releases/latest", "p2pcli-release")
    .then(function (rel) {
      var tag = String(rel.tag_name || "").replace(/^v/, "");
      if (!/^\d+\.\d+\.\d+/.test(tag)) return;
      (rel.assets || []).forEach(function (a) { assetUrls[a.name] = a.browser_download_url; });
      version = tag;
      applyDownloads();
    })
    .catch(function () {});

  cachedJson("https://api.github.com/repos/" + REPO, "p2pcli-repo")
    .then(function (repo) {
      var n = repo.stargazers_count;
      if (!n) return;
      var s = document.getElementById("gh-stars");
      s.textContent = n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
      s.hidden = false;
    })
    .catch(function () {});
})();
