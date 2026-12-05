/**
 * 首屏的连接演示：输设备码和密码 → 几条路一起试、直连先通 → 那边开会话、AI 在干活。
 * 从原来的 home.js 搬过来，照旧直接改 DOM（每帧都在变，走 React 渲染没必要）；页面上的结构在 Hero.tsx 里。
 */
import { isZh } from "../lib/lang";

function bi(zh: string, en: string) {
  return '<span class="zh">' + zh + '</span><span class="en">' + en + "</span>";
}

export function createHeroDemo(root: HTMLElement, reduceMotion: boolean) {
  const q = (id: string) => root.querySelector<HTMLElement>("#" + id)!;
  const CODE = "773803072";
  const PW = "k7m2qx";
  const slots = Array.from(root.querySelectorAll<HTMLElement>("#slots i"));
  const pw = q("pw"), btn = q("f-btn");
  const formLayer = q("layer-form"), termLayer = q("layer-term"), term = q("term");
  const remote = q("node-remote"), proc = q("proc");
  const paths = { relay: q("p-relay"), punch: q("p-punch"), direct: q("p-direct") };
  const relayNode = q("relay-node"), punchNode = q("punch-node");
  const status = q("wire-status"), statusText = q("ws-text");
  const wire = root.querySelector<HTMLElement>(".wire")!;
  const packets = q("packets");
  let run = 0;
  let timers: ReturnType<typeof setTimeout>[] = [];
  let trickle: ReturnType<typeof setInterval> | null = null;

  function sleep(ms: number, id: number): Promise<void> {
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

  function packet(back: boolean) {
    if (reduceMotion || !packets.offsetWidth) return;
    let p = document.createElement("i");
    p.className = back ? "pkt back" : "pkt";
    p.style.top = "50%";
    packets.appendChild(p);
    let a = p.animate(
      back ? [{ left: "100%" }, { left: "0%" }] : [{ left: "0%" }, { left: "100%" }],
      { duration: 620 + Math.random() * 160, easing: "linear" }
    );
    a.onfinish = function () { p.remove(); };
  }
  function burst(n: number, back: boolean) {
    for (let k = 0; k < n; k++) timers.push(setTimeout(packet.bind(null, back), k * 90));
  }

  function setStatus(zh: string, en: string) { statusText.innerHTML = bi(zh, en); }
  
  function reset() {
    slots.forEach(function (s) { s.textContent = ""; s.classList.remove("is-cur"); });
    pw.textContent = "";
    btn.classList.remove("is-ready", "is-press");
    formLayer.classList.add("is-on");
    termLayer.classList.remove("is-on");
    term.innerHTML = "";
    proc.innerHTML = "";
    remote.classList.remove("is-live");
    (Object.keys(paths) as (keyof typeof paths)[]).forEach(function (k) { paths[k].setAttribute("class", "path path-" + k); });
    relayNode.className = "relay-node";
    punchNode.className = "punch-node";
    status.classList.remove("is-won");
    wire.classList.remove("is-won");
    setStatus("等你输入", "waiting");
  }

  function procItem(name: string, zh: string, en: string, done?: boolean) {
    let li = document.createElement("li");
    if (done) li.className = "is-done";
    li.innerHTML = "<b>" + name + "</b><span>" + bi(zh, en) + "</span>";
    proc.appendChild(li);
    while (proc.children.length > 7) proc.firstElementChild!.remove();
    return li;
  }

  function cursor() { return '<span class="cursor"></span>'; }
  function dropCursor() { let c = term.querySelector(".cursor"); if (c) c.remove(); }
  function line(html: string) {
    dropCursor();
    term.insertAdjacentHTML("beforeend", "<div>" + html + "</div>" + cursor());
    while (term.children.length > 16) term.firstElementChild!.remove();
  }
  async function typeLine(prefix: string, text: string, id: number) {
    dropCursor();
    let div = document.createElement("div");
    div.innerHTML = prefix;
    let span = document.createElement("span");
    span.className = "t-user";
    div.appendChild(span);
    div.insertAdjacentHTML("beforeend", cursor());
    term.appendChild(div);
    let chars = Array.from(text);
    for (let k = 0; k < chars.length; k++) {
      span.textContent += chars[k];
      if (k % 3 === 0) packet(false);
      await sleep(26 + Math.random() * 38, id);
    }
  }

  async function play(id: number) {
    let zh = isZh();
    reset();
    await sleep(900, id);

    // 1. 输设备码和配对密码
    for (let k = 0; k < slots.length; k++) {
      slots.forEach(function (s) { s.classList.remove("is-cur"); });
      slots[k].classList.add("is-cur");
      slots[k].textContent = CODE[k];
      await sleep(95 + Math.random() * 80, id);
    }
    slots[slots.length - 1].classList.remove("is-cur");
    for (let j = 0; j < PW.length; j++) {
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
    (["relay", "punch", "direct"] as const).forEach(function (k) { paths[k].classList.add("is-trying"); });
    relayNode.classList.add("is-trying");
    punchNode.classList.add("is-trying");
    await sleep(1500, id);
    paths.direct.classList.remove("is-trying");
    paths.direct.classList.add("is-won");
    (["relay", "punch"] as const).forEach(function (k) { paths[k].classList.remove("is-trying"); paths[k].classList.add("is-lost"); });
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

    let PROMPT = '<span class="t-prompt">❯</span> ';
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
    let cargo = procItem("cargo", "test auth …", "test auth …");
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
    let zh = isZh();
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
    let id = run;
    play(id).then(function () { if (id === run) loop(); }).catch(function () {});
  }

  function restart() {
    stopAll();
    if (reduceMotion) { renderStatic(); return; }
    loop();
  }

  return { restart, stop: stopAll };
}
