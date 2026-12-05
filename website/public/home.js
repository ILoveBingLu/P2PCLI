(function () {
  "use strict";

  var REPO = "ILoveBingLu/P2PCLI";
  var BAKED_VERSION = "0.1.32";
  var root = document.documentElement;
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  root.classList.add("js");

  function isZh() { return root.lang.toLowerCase().indexOf("zh") === 0; }
  function bi(zh, en) { return '<span class="zh">' + zh + '</span><span class="en">' + en + "</span>"; }
  function $(id) { return document.getElementById(id); }

  /* ---------- 语言 ---------- */
  function applyLang() {
    document.querySelectorAll("[data-doc]").forEach(function (a) {
      a.href = "docs.html?doc=" + encodeURIComponent(a.getAttribute("data-doc"));
    });
    document.title = isZh() ? "P2PCLI — 两台电脑，一根线" : "P2PCLI — Two computers. One wire.";
    renderCli();
  }
  $("lang-btn").addEventListener("click", function () {
    root.lang = isZh() ? "en" : "zh-CN";
    try { localStorage.setItem("p2pcli-lang", root.lang); } catch (e) {}
    applyLang();
    demo.restart();
  });

  /* ---------- 顶栏滚动后加分隔线 ---------- */
  var nav = document.querySelector(".nav");
  function onScroll() { nav.classList.toggle("is-scrolled", window.scrollY > 8); }
  window.addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  /* ---------- 首屏右边的玻璃图标（照 app/src/components/GlassLogo.tsx） ---------- */
  (function () {
    var host = $("glass-logo");
    if (!host) return;
    // 从下往上：尖括号、下划线、光芒、指针。depth 是倾斜到底时错开多少（占边长的百分比）
    var LAYERS = [
      { name: "chevron", top: "#86efc4", base: "#34d399", depth: 2.5,
        shape: '<g fill="none" stroke-width="84" stroke-linecap="round"><line x1="196" y1="420" x2="356" y2="565"/><line x1="356" y1="565" x2="196" y2="710"/></g>' },
      { name: "cursor", top: "#ffffff", base: "#c9ced6", depth: 4,
        shape: '<rect x="424" y="668" width="316" height="84" rx="42" stroke="none"/>' },
      { name: "rays", top: "#a9cdfd", base: "#60a5fa", depth: 6,
        shape: '<g fill="none" stroke-width="60" stroke-linecap="round"><path d="M698 290.4 650 336"/><path d="M484.4 384 414.8 364.8"/><path d="M506 480 460.4 528"/><path d="M534.8 244.8 554 314.4"/></g>' },
      { name: "pointer", top: "#a9cdfd", base: "#60a5fa", depth: 7.5,
        shape: '<path stroke-width="60" stroke-linejoin="round" d="M578.89 424.56A11.95 11.95 0 0 1 594.56 408.89L858.56 516.89A12 12 0 0 1 856.78 539.66L752.41 564.65A24 24 0 0 0 734.65 582.38L709.69 686.78A12 12 0 0 1 686.89 688.56Z"/>' }
    ];
    var box = 'maskUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024"';
    var html = '<div class="glass-logo-stack">';
    LAYERS.forEach(function (l) {
      var id = "gl-" + l.name;
      var use = function (attrs) { return '<use href="#' + id + '" ' + attrs + "/>"; };
      html +=
        '<svg viewBox="141 103 760 760" class="glass-logo-layer" style="--d:' + l.depth + '">' +
        "<defs>" +
        '<g id="' + id + '">' + l.shape + "</g>" +
        '<linearGradient id="' + id + '-fill" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="' + l.top + '"/><stop offset="1" stop-color="' + l.base + '"/></linearGradient>' +
        '<filter id="' + id + '-blur" filterUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024"><feGaussianBlur stdDeviation="16"/></filter>' +
        '<mask id="' + id + '-hi" ' + box + ">" + use('fill="#fff" stroke="#fff"') + use('fill="#000" stroke="#000" transform="translate(10 13)"') + "</mask>" +
        '<mask id="' + id + '-lo" ' + box + ">" + use('fill="#fff" stroke="#fff"') + use('fill="#000" stroke="#000" transform="translate(-7 -9)"') + "</mask>" +
        "</defs>" +
        '<g class="glass-logo-shadow">' + use('fill="#000" stroke="#000" filter="url(#' + id + '-blur)"') + "</g>" +
        use('fill="url(#' + id + '-fill)" stroke="url(#' + id + '-fill)" class="glass-logo-body"') +
        use('fill="#fff" stroke="#fff" mask="url(#' + id + '-hi)" class="glass-logo-hi"') +
        use('fill="#fff" stroke="#fff" mask="url(#' + id + '-lo)" class="glass-logo-lo"') +
        "</svg>";
    });
    host.innerHTML = html + "</div>";
    if (reduceMotion) return;

    // 跟随鼠标的弹簧：临界阻尼不回弹，0.35 秒左右跟上
    var OMEGA = (2 * Math.PI) / 0.35;
    var S = { x: { p: 0, v: 0, to: 0 }, y: { p: 0, v: 0, to: 0 }, lift: { p: 0, v: 0, to: 0 } };
    var frame = 0, last = 0;
    function tick(now) {
      var dt = Math.min((now - last) / 1000, 1 / 30);
      last = now;
      var moving = false;
      [S.x, S.y, S.lift].forEach(function (s) {
        s.v += (OMEGA * OMEGA * (s.to - s.p) - 2 * OMEGA * s.v) * dt;
        s.p += s.v * dt;
        if (Math.abs(s.to - s.p) < 1e-3 && Math.abs(s.v) < 1e-3) { s.p = s.to; s.v = 0; } else moving = true;
      });
      host.style.setProperty("--gx", S.x.p.toFixed(4));
      host.style.setProperty("--gy", S.y.p.toFixed(4));
      host.style.setProperty("--gl", S.lift.p.toFixed(4));
      frame = moving ? requestAnimationFrame(tick) : 0;
    }
    function aim(x, y, lift) {
      S.x.to = x; S.y.to = y; S.lift.to = lift;
      if (!frame) { last = performance.now(); frame = requestAnimationFrame(tick); }
    }
    function clamp(v) { return Math.max(-1, Math.min(1, v)); }

    // 图标很大，跟着整个首屏里的鼠标走：鼠标在图标上时完全浮起，在首屏别处时浮起一半
    var hero = $("hero");
    hero.addEventListener("pointermove", function (e) {
      if (e.pointerType !== "mouse") return;
      var r = host.getBoundingClientRect();
      var cx = r.left + r.width / 2, cy = r.top + r.height / 2;
      var inside = e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
      aim(clamp((e.clientX - cx) / (r.width * 0.6)), clamp((e.clientY - cy) / (r.height * 0.6)), inside ? 1 : 0.4);
    });
    hero.addEventListener("pointerleave", function () { aim(0, 0, 0); });

    // 没有鼠标的设备（触屏）：慢慢自己晃
    if (window.matchMedia("(hover: none)").matches) {
      var t = 0;
      setInterval(function () { t += 1; aim(Math.sin(t * 0.9) * 0.45, Math.cos(t * 0.7) * 0.35, 0.5); }, 1800);
    }
  })();

  /* ---------- 首屏：两台电脑，一根线 ---------- */
  var demo = (function () {
    var CODE = "773803072";
    var PW = "k7m2qx";
    var slots = Array.prototype.slice.call(document.querySelectorAll("#slots i"));
    var pw = $("pw"), btn = $("f-btn");
    var formLayer = $("layer-form"), termLayer = $("layer-term"), term = $("term");
    var remote = $("node-remote"), proc = $("proc");
    var paths = { relay: $("p-relay"), punch: $("p-punch"), direct: $("p-direct") };
    var relayNode = $("relay-node"), punchNode = $("punch-node");
    var status = $("wire-status"), statusText = $("ws-text");
    var wire = document.querySelector(".wire");
    var packets = $("packets");
    var run = 0, timers = [], trickle = null;

    function sleep(ms, id) {
      return new Promise(function (resolve, reject) {
        timers.push(setTimeout(function () { id === run ? resolve() : reject("stop"); }, ms));
      });
    }
    function stopAll() {
      run++;
      timers.forEach(clearTimeout);
      timers = [];
      if (trickle) { clearInterval(trickle); trickle = null; }
      packets.innerHTML = "";
    }

    function packet(back) {
      if (reduceMotion || !packets.offsetWidth) return;
      var p = document.createElement("i");
      p.className = back ? "pkt back" : "pkt";
      p.style.top = "50%";
      packets.appendChild(p);
      var a = p.animate(
        back ? [{ left: "100%" }, { left: "0%" }] : [{ left: "0%" }, { left: "100%" }],
        { duration: 620 + Math.random() * 160, easing: "linear" }
      );
      a.onfinish = function () { p.remove(); };
    }
    function burst(n, back) {
      for (var k = 0; k < n; k++) timers.push(setTimeout(packet.bind(null, back), k * 90));
    }

    function setStatus(zh, en) { statusText.innerHTML = bi(zh, en); }
    function cls(el, name, on) { el.classList.toggle(name, on); }

    function reset() {
      slots.forEach(function (s) { s.textContent = ""; s.classList.remove("is-cur"); });
      pw.textContent = "";
      btn.classList.remove("is-ready", "is-press");
      formLayer.classList.add("is-on");
      termLayer.classList.remove("is-on");
      term.innerHTML = "";
      proc.innerHTML = "";
      remote.classList.remove("is-live");
      Object.keys(paths).forEach(function (k) { paths[k].setAttribute("class", "path path-" + k); });
      relayNode.className = "relay-node";
      punchNode.className = "punch-node";
      status.classList.remove("is-won");
      wire.classList.remove("is-won");
      setStatus("等你输入", "waiting");
    }

    function procItem(name, zh, en, done) {
      var li = document.createElement("li");
      if (done) li.className = "is-done";
      li.innerHTML = "<b>" + name + "</b><span>" + bi(zh, en) + "</span>";
      proc.appendChild(li);
      while (proc.children.length > 7) proc.firstChild.remove();
      return li;
    }

    function cursor() { return '<span class="cursor"></span>'; }
    function dropCursor() { var c = term.querySelector(".cursor"); if (c) c.remove(); }
    function line(html) {
      dropCursor();
      term.insertAdjacentHTML("beforeend", "<div>" + html + "</div>" + cursor());
      while (term.children.length > 16) term.firstChild.remove();
    }
    async function typeLine(prefix, text, id) {
      dropCursor();
      var div = document.createElement("div");
      div.innerHTML = prefix;
      var span = document.createElement("span");
      span.className = "t-user";
      div.appendChild(span);
      div.insertAdjacentHTML("beforeend", cursor());
      term.appendChild(div);
      var chars = Array.from(text);
      for (var k = 0; k < chars.length; k++) {
        span.textContent += chars[k];
        if (k % 3 === 0) packet(false);
        await sleep(26 + Math.random() * 38, id);
      }
    }

    async function play(id) {
      var zh = isZh();
      reset();
      await sleep(900, id);

      // 1. 输设备码和配对密码
      for (var k = 0; k < slots.length; k++) {
        slots.forEach(function (s) { s.classList.remove("is-cur"); });
        slots[k].classList.add("is-cur");
        slots[k].textContent = CODE[k];
        await sleep(95 + Math.random() * 80, id);
      }
      slots[slots.length - 1].classList.remove("is-cur");
      for (var j = 0; j < PW.length; j++) {
        pw.textContent += "•";
        await sleep(90 + Math.random() * 60, id);
      }
      btn.classList.add("is-ready");
      await sleep(450, id);
      btn.classList.add("is-press");
      await sleep(150, id);
      btn.classList.remove("is-press");

      // 2. 找路：几条一起试，直连先通
      setStatus("正在找路…", "finding a path…");
      ["relay", "punch", "direct"].forEach(function (k) { paths[k].classList.add("is-trying"); });
      relayNode.classList.add("is-trying");
      punchNode.classList.add("is-trying");
      await sleep(1500, id);
      paths.direct.classList.remove("is-trying");
      paths.direct.classList.add("is-won");
      ["relay", "punch"].forEach(function (k) { paths[k].classList.remove("is-trying"); paths[k].classList.add("is-lost"); });
      relayNode.className = "relay-node is-lost";
      punchNode.className = "punch-node is-lost";
      setStatus("IPv6 直连 · 12 ms", "IPv6 direct · 12 ms");
      status.classList.add("is-won");
      wire.classList.add("is-won");
      burst(4, false);
      await sleep(260, id);
      burst(4, true);
      await sleep(400, id);

      // 3. 连上了：这边是窗口，那边真的在跑
      remote.classList.add("is-live");
      formLayer.classList.remove("is-on");
      termLayer.classList.add("is-on");
      procItem("tmux", "开了会话 p2pcli-1", "session p2pcli-1 started");
      trickle = setInterval(function () { packet(Math.random() < 0.5); }, 900);
      term.innerHTML = cursor();
      await sleep(500, id);

      var PROMPT = '<span class="t-prompt">❯</span> ';
      await typeLine(PROMPT, "claude", id);
      procItem("claude", "启动", "started");
      burst(3, true);
      await sleep(450, id);
      line('<span class="t-tool">✻</span> <span class="t-user">Claude Code</span> <span class="t-dim">~/Projects/api</span>');
      await sleep(500, id);
      await typeLine('<span class="t-dim">&gt;</span> ', zh ? "修一下 /login 偶发 500，再跑一遍测试" : "Fix the random 500 on /login and rerun the tests", id);
      await sleep(600, id);
      line('<span class="t-tool">⏺</span> Read(<span class="t-path">src/routes/auth.rs</span>)');
      procItem("claude", "读 src/routes/auth.rs", "reads src/routes/auth.rs");
      burst(3, true);
      await sleep(800, id);
      line('<span class="t-tool">⏺</span> Update(<span class="t-path">auth.rs</span>) <span class="t-add">+6</span> <span class="t-del">−2</span>');
      procItem("claude", "写 src/routes/auth.rs", "writes src/routes/auth.rs");
      burst(3, true);
      await sleep(800, id);
      line('<span class="t-tool">⏺</span> Bash(cargo test auth)');
      var cargo = procItem("cargo", "test auth …", "test auth …");
      burst(2, true);
      await sleep(1300, id);
      cargo.classList.add("is-done");
      line('<span class="t-dim">  ⎿ </span><span class="t-ok">14 passed; 0 failed</span>');
      procItem("cargo", "14 passed", "14 passed", true);
      burst(3, true);
      await sleep(600, id);
      line('<span class="t-tool">⏺</span> <span class="t-user">' + (zh ? "修好了，要我提交吗？" : "Fixed. Want me to commit?") + "</span>");
      burst(2, true);
      await sleep(6000, id);
    }

    function renderStatic() {
      reset();
      formLayer.classList.remove("is-on");
      termLayer.classList.add("is-on");
      remote.classList.add("is-live");
      paths.direct.classList.add("is-won");
      paths.relay.classList.add("is-lost");
      paths.punch.classList.add("is-lost");
      relayNode.className = "relay-node is-lost";
      punchNode.className = "punch-node is-lost";
      status.classList.add("is-won");
      wire.classList.add("is-won");
      setStatus("IPv6 直连 · 12 ms", "IPv6 direct · 12 ms");
      var zh = isZh();
      term.innerHTML =
        '<div><span class="t-prompt">❯</span> <span class="t-user">claude</span></div>' +
        '<div><span class="t-dim">&gt;</span> <span class="t-user">' + (zh ? "修一下 /login 偶发 500，再跑一遍测试" : "Fix the random 500 on /login and rerun the tests") + "</span></div>" +
        '<div><span class="t-tool">⏺</span> Read(<span class="t-path">src/routes/auth.rs</span>)</div>' +
        '<div><span class="t-tool">⏺</span> Bash(cargo test auth)</div>' +
        '<div><span class="t-dim">  ⎿ </span><span class="t-ok">14 passed; 0 failed</span></div>';
      procItem("tmux", "开了会话 p2pcli-1", "session p2pcli-1 started", true);
      procItem("claude", "写 src/routes/auth.rs", "writes src/routes/auth.rs", true);
      procItem("cargo", "14 passed", "14 passed", true);
    }

    function loop() {
      var id = run;
      play(id).then(function () { if (id === run) loop(); }).catch(function () {});
    }

    function restart() {
      stopAll();
      if (reduceMotion) { renderStatic(); return; }
      loop();
    }
    return { restart: restart };
  })();

  /* ---------- 抓包日志：滚到了一行一行出来 ---------- */
  var rows = Array.prototype.slice.call(document.querySelectorAll(".log-row:not(.log-th)"));
  if ("IntersectionObserver" in window && !reduceMotion) {
    rows.forEach(function (r) { r.classList.add("is-pending"); });
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (e) {
        if (!e.isIntersecting) return;
        io.unobserve(e.target);
        var idx = rows.indexOf(e.target);
        setTimeout(function () { e.target.classList.remove("is-pending"); }, (idx % 4) * 90);
      });
    }, { rootMargin: "0px 0px -10% 0px" });
    rows.forEach(function (r) { io.observe(r); });
  }

  /* ---------- 命令行 ---------- */
  var cliKey = "exec";
  var CLI = {
    exec: {
      raw: "p2pcli devices\np2pcli exec mini -- cargo test --quiet",
      zh: '<span class="c"># 连过的设备、在不在线、延迟多少</span>\n<span class="p">❯</span> p2pcli devices\n<span class="o">工作室 Mac mini   </span><span class="g">● 12 ms</span><span class="o">    办公室 PC   </span><span class="g">● 24 ms</span>\n\n<span class="c"># 在那台电脑上跑命令，输出和退出码原样回来</span>\n<span class="p">❯</span> p2pcli exec mini -- cargo test --quiet\n<span class="o">test result: </span><span class="g">ok</span><span class="o">. 142 passed; 0 failed</span>\n\n<span class="c"># 输出 JSON，给脚本和本机的 AI 读</span>\n<span class="p">❯</span> p2pcli exec mini --cwd ~/Projects/api --json -- git status -sb',
      en: '<span class="c"># Paired devices, online status and latency</span>\n<span class="p">❯</span> p2pcli devices\n<span class="o">studio-mac   </span><span class="g">● 12 ms</span><span class="o">    office-pc   </span><span class="g">● 24 ms</span>\n\n<span class="c"># Run a command over there; output and exit code come back as-is</span>\n<span class="p">❯</span> p2pcli exec mini -- cargo test --quiet\n<span class="o">test result: </span><span class="g">ok</span><span class="o">. 142 passed; 0 failed</span>\n\n<span class="c"># JSON output for scripts and your local AI</span>\n<span class="p">❯</span> p2pcli exec mini --cwd ~/Projects/api --json -- git status -sb'
    },
    edit: {
      raw: "p2pcli cat mini ~/Projects/api/src/auth.rs -n\np2pcli edit mini ~/Projects/api/src/auth.rs --old 'unwrap()' --new 'unwrap_or_default()'",
      zh: '<span class="c"># 直接读那台电脑上的文件，不用拉回来</span>\n<span class="p">❯</span> p2pcli cat mini ~/Projects/api/src/auth.rs -n\n\n<span class="c"># 按原文精确替换，写回前核对有没有被别人改过</span>\n<span class="p">❯</span> p2pcli edit mini ~/Projects/api/src/auth.rs \\\n    --old <span class="s">\'unwrap()\'</span> --new <span class="s">\'unwrap_or_default()\'</span>\n\n<span class="c"># 还有 grep / ls / find / mkdir / mv / rm（移到废纸篓）</span>\n<span class="p">❯</span> p2pcli grep mini <span class="s">\'SessionExpired\'</span> ~/Projects/api/src',
      en: '<span class="c"># Read remote files directly, no pulling</span>\n<span class="p">❯</span> p2pcli cat mini ~/Projects/api/src/auth.rs -n\n\n<span class="c"># Exact-match edit, checked for conflicting changes first</span>\n<span class="p">❯</span> p2pcli edit mini ~/Projects/api/src/auth.rs \\\n    --old <span class="s">\'unwrap()\'</span> --new <span class="s">\'unwrap_or_default()\'</span>\n\n<span class="c"># Also grep, ls, find, mkdir, mv and rm (to Trash)</span>\n<span class="p">❯</span> p2pcli grep mini <span class="s">\'SessionExpired\'</span> ~/Projects/api/src'
    },
    files: {
      raw: "p2pcli send mini report.pdf ./assets --to ~/inbox\np2pcli pull mini ~/Projects/api/out.log",
      zh: '<span class="c"># 发文件或文件夹：8 路并发，BLAKE3 校验</span>\n<span class="p">❯</span> p2pcli send mini report.pdf ./assets --to ~/inbox\n<span class="o">sent 42.6 MiB in 1.4s (8 streams, BLAKE3 verified)</span>\n\n<span class="c"># 把那边的日志拉到当前目录</span>\n<span class="p">❯</span> p2pcli pull mini ~/Projects/api/out.log\n\n<span class="c"># 最近收到的文件</span>\n<span class="p">❯</span> p2pcli inbox',
      en: '<span class="c"># Send files or folders: 8 streams, BLAKE3-verified</span>\n<span class="p">❯</span> p2pcli send mini report.pdf ./assets --to ~/inbox\n<span class="o">sent 42.6 MiB in 1.4s (8 streams, BLAKE3 verified)</span>\n\n<span class="c"># Pull a log from over there into this folder</span>\n<span class="p">❯</span> p2pcli pull mini ~/Projects/api/out.log\n\n<span class="c"># Recently received files</span>\n<span class="p">❯</span> p2pcli inbox'
    }
  };
  function renderCli() { $("cli-code").innerHTML = isZh() ? CLI[cliKey].zh : CLI[cliKey].en; }
  document.querySelectorAll(".cli-tab").forEach(function (b) {
    b.addEventListener("click", function () {
      cliKey = b.getAttribute("data-cli");
      document.querySelectorAll(".cli-tab").forEach(function (x) { x.classList.toggle("is-active", x === b); });
      renderCli();
    });
  });
  $("cli-copy").addEventListener("click", function () {
    var btn = this;
    if (!navigator.clipboard) return;
    navigator.clipboard.writeText(CLI[cliKey].raw).then(function () {
      var old = btn.innerHTML;
      btn.innerHTML = '<svg class="i"><use href="#i-check"/></svg>' + bi("已复制", "Copied");
      setTimeout(function () { btn.innerHTML = old; }, 1600);
    }).catch(function () {});
  });

  /* ---------- 下载：认平台、跟着 GitHub Releases 走 ---------- */
  var version = BAKED_VERSION, assetUrls = {}, platform = null;
  function urlFor(suffix) {
    var name = "P2PCLI_" + version + "_" + suffix;
    return assetUrls[name] || "https://github.com/" + REPO + "/releases/download/v" + version + "/" + name;
  }
  function applyDownloads() {
    document.querySelectorAll(".ver").forEach(function (v) { v.textContent = "v" + version; });
    document.querySelectorAll("[data-asset]").forEach(function (a) { a.href = urlFor(a.getAttribute("data-asset")); });
    if (!platform) return;
    var btn = $("hero-download");
    btn.href = platform.asset ? urlFor(platform.asset) : "#download";
    $("hero-download-label").innerHTML = platform.label;
    $("hero-meta").innerHTML = bi("全部平台 · " + platform.sub[0], "All platforms · " + platform.sub[1]);
    document.querySelectorAll(".dl-row").forEach(function (r) { r.classList.toggle("current", r.getAttribute("data-os") === platform.os); });
    document.querySelectorAll("[data-asset]").forEach(function (a) { a.classList.toggle("rec", a.getAttribute("data-asset") === platform.asset); });
  }
  function detect() {
    var ua = navigator.userAgent, uad = navigator.userAgentData;
    var high = uad && uad.getHighEntropyValues
      ? uad.getHighEntropyValues(["architecture", "bitness"]).catch(function () { return {}; })
      : Promise.resolve({});
    return high.then(function (h) {
      var arch = (h.architecture || "").toLowerCase();
      if (/Android/i.test(ua)) return { os: "mobile", asset: "android-arm64.apk", label: bi("下载 Android 版", "Download for Android"), sub: ["预览版", "Preview"] };
      if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) return { os: "mobile", asset: null, label: bi("iPhone 预览版", "iPhone preview"), sub: ["需自签", "Unsigned"] };
      if (/Mac/.test(ua)) {
        var intel = arch === "x86";
        return { os: "mac", asset: intel ? "x64.dmg" : "aarch64.dmg", label: bi("下载 macOS 版", "Download for macOS"), sub: intel ? ["Intel 芯片", "Intel"] : ["Apple 芯片", "Apple silicon"] };
      }
      if (/Win/.test(ua)) {
        var a = "x64-setup.exe", sub = ["64 位", "64-bit"];
        if (arch === "arm") { a = "arm64-setup.exe"; sub = ["ARM64", "ARM64"]; }
        else if (h.bitness === "32" || (!uad && !/Win64|WOW64|x64/.test(ua))) { a = "x86-setup.exe"; sub = ["32 位", "32-bit"]; }
        return { os: "win", asset: a, label: bi("下载 Windows 版", "Download for Windows"), sub: sub };
      }
      if (/Linux|X11/.test(ua)) {
        var arm = arch === "arm" || /aarch64|arm64/i.test(ua);
        return { os: "linux", asset: arm ? "arm64.AppImage" : "x64.AppImage", label: bi("下载 Linux 版", "Download for Linux"), sub: arm ? ["ARM64", "ARM64"] : ["x64", "x64"] };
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
  applyDownloads();
  demo.restart();
  detect().then(function (p) { platform = p; applyDownloads(); });
  cachedJson("https://api.github.com/repos/" + REPO + "/releases/latest", "p2pcli-release")
    .then(function (rel) {
      var tag = String(rel.tag_name || "").replace(/^v/, "");
      if (!/^\d+\.\d+\.\d+$/.test(tag)) return;
      (rel.assets || []).forEach(function (a) { assetUrls[a.name] = a.browser_download_url; });
      version = tag;
      applyDownloads();
    })
    .catch(function () {});
  cachedJson("https://api.github.com/repos/" + REPO, "p2pcli-repo")
    .then(function (repo) {
      var n = repo.stargazers_count;
      if (!n) return;
      var txt = n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
      ["gh-stars", "star-n"].forEach(function (id) { var s = $(id); s.textContent = txt; s.hidden = false; });
    })
    .catch(function () {});
})();
