(function () {
  "use strict";

  var REPO = "ILoveBingLu/P2PCLI";
  var DOCS = window.P2PCLI_DOCS || [];
  var root = document.documentElement;
  function isZh() { return root.lang.toLowerCase().indexOf("zh") === 0; }

  var GROUPS = [
    { id: "guide", zh: "使用与安装", en: "Guide" },
    { id: "ops", zh: "服务与自建", en: "Self-hosting" },
    { id: "dev", zh: "开发与协作", en: "Development" },
    { id: "releases", zh: "版本记录", en: "Releases" }
  ];

  function currentDocId() {
    var m = /[?&]doc=([^&#]+)/.exec(location.search);
    var id = m ? decodeURIComponent(m[1]) : "usage";
    return DOCS.some(function (d) { return d.id === id; }) ? id : "usage";
  }

  function docTitle(d) { return isZh() ? d.titleZh : d.titleEn; }

  function renderSidebar(activeId) {
    var side = document.getElementById("docs-side");
    var sel = document.getElementById("docs-select");
    var zh = isZh();

    side.innerHTML = GROUPS.map(function (g) {
      var items = DOCS.filter(function (d) { return d.group === g.id; });
      if (!items.length) return "";
      var links = items.map(function (d) {
        var cls = "ds-link" + (d.id === activeId ? " is-active" : "");
        return '<a class="' + cls + '" href="?doc=' + d.id + '" data-doc-jump="' + d.id + '">' + docTitle(d) + "</a>";
      }).join("");
      return '<div><div class="ds-group-title">' + (zh ? g.zh : g.en) + '</div><div class="ds-list">' + links + "</div></div>";
    }).join("");

    sel.innerHTML = DOCS.map(function (d) {
      return '<option value="' + d.id + '"' + (d.id === activeId ? " selected" : "") + ">" + docTitle(d) + "</option>";
    }).join("");
  }

  function renderDoc(id, push) {
    var idx = DOCS.findIndex(function (d) { return d.id === id; });
    if (idx < 0) idx = 0;
    var doc = DOCS[idx];
    var zh = isZh();
    var view = zh ? doc.zh : doc.en;

    if (push) {
      var url = "?doc=" + encodeURIComponent(doc.id);
      if (location.hash) url += location.hash;
      history.pushState({ doc: doc.id }, "", url);
    }

    renderSidebar(doc.id);
    document.title = docTitle(doc) + " — P2PCLI";
    // 每篇文档各自的规范地址，搜索引擎不会把它们当成同一页
    var canonical = document.getElementById("canonical");
    if (canonical) canonical.href = "https://www.p2pcli.cn/docs?doc=" + encodeURIComponent(doc.id);

    var prose = document.getElementById("docs-prose");
    prose.innerHTML = view.html;

    // 复制按钮
    prose.querySelectorAll(".doc-copy").forEach(function (btn) {
      btn.textContent = zh ? "复制" : "Copy";
      btn.addEventListener("click", function () {
        var code = btn.parentElement.querySelector("code").textContent;
        if (!navigator.clipboard) return;
        navigator.clipboard.writeText(code).then(function () {
          btn.textContent = zh ? "已复制" : "Copied";
          setTimeout(function () { btn.textContent = zh ? "复制" : "Copy"; }, 1500);
        }).catch(function () {});
      });
    });

    // 右侧本页目录
    var toc = document.getElementById("docs-toc");
    if (view.toc && view.toc.length) {
      toc.innerHTML =
        '<div class="toc-title">' + (zh ? "本页目录" : "ON THIS PAGE") + '</div><div class="toc-list">' +
        view.toc.map(function (h) {
          return '<a class="toc-link' + (h.level === 3 ? " is-sub" : "") + '" href="#' + h.id + '">' + h.text + "</a>";
        }).join("") +
        "</div>";
    } else {
      toc.innerHTML = "";
    }

    // 上一篇 / 下一篇
    var pager = document.getElementById("docs-pager");
    var prev = idx > 0 ? DOCS[idx - 1] : null;
    var next = idx + 1 < DOCS.length ? DOCS[idx + 1] : null;
    pager.innerHTML =
      (prev
        ? '<a class="pager-card" href="?doc=' + prev.id + '" data-doc-jump="' + prev.id + '"><small>' + (zh ? "上一篇" : "Previous") + "</small><strong>← " + docTitle(prev) + "</strong></a>"
        : "<div></div>") +
      (next
        ? '<a class="pager-card is-next" href="?doc=' + next.id + '" data-doc-jump="' + next.id + '"><small>' + (zh ? "下一篇" : "Next") + "</small><strong>" + docTitle(next) + " →</strong></a>"
        : "<div></div>");

    // 原文链接
    var src = document.getElementById("docs-src");
    src.href = view.source === "docs/releases"
      ? "https://github.com/" + REPO + "/releases"
      : "https://github.com/" + REPO + "/blob/main/" + view.source;
  }

  document.addEventListener("click", function (e) {
    var a = e.target.closest("[data-doc-jump]");
    if (!a) return;
    e.preventDefault();
    var targetDoc = a.getAttribute("data-doc-jump");
    var href = a.getAttribute("href") || "";
    var lm = /[?&]lang=(zh|en)/.exec(href);
    if (lm) {
      root.lang = lm[1] === "zh" ? "zh-CN" : "en";
      try { localStorage.setItem("p2pcli-lang", root.lang); } catch (err) {}
    }
    renderDoc(targetDoc, true);
    window.scrollTo({ top: 0, behavior: "instant" });
  });

  document.getElementById("docs-select").addEventListener("change", function () {
    renderDoc(this.value, true);
    window.scrollTo({ top: 0, behavior: "instant" });
  });

  document.getElementById("lang-btn").addEventListener("click", function () {
    root.lang = isZh() ? "en" : "zh-CN";
    try { localStorage.setItem("p2pcli-lang", root.lang); } catch (e) {}
    renderDoc(currentDocId(), false);
  });

  window.addEventListener("popstate", function () {
    renderDoc(currentDocId(), false);
  });

  renderDoc(currentDocId(), false);

  // GitHub star 数
  try {
    var c = JSON.parse(sessionStorage.getItem("p2pcli-repo") || "null");
    if (c && c.d && c.d.stargazers_count) {
      var s = document.getElementById("gh-stars");
      var n = c.d.stargazers_count;
      s.textContent = n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
      s.hidden = false;
    }
  } catch (e) {}
})();
