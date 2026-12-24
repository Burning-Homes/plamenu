"use strict";
// Enhancements for standalone search and the same forms in Home columns.
// No persistent storage of query text unless the member explicitly opts in.
(() => {
  const preferenceKey = name => "plamenu.search." + name + "." + document.body.dataset.viewer;
  const enabled = name => {
    try { return localStorage.getItem(preferenceKey(name)) !== "off"; }
    catch { return true; }
  };

  // Use the rendered field list as the operator vocabulary so a member only
  // sees choices they could have made with this form.
  function completions(form, text) {
    const match = text.match(/(?:^|\s)(-?)([a-z]+):([a-z-]*)$/i);
    if (!match) return [];
    const key = match[2].toLowerCase();
    const prefix = match[3].toLowerCase();
    const head = text.slice(0, text.length - prefix.length);
    const select = form.elements.namedItem(key === "sort" ? "sort" : "f." + key);
    let choices = [];
    if (key === "type") {
      const page = form.closest("[data-search-page]");
      choices = [...page.querySelectorAll("a[data-search-scope]")].map(a =>
        [a.dataset.searchScope, (a.querySelector("strong") || a).textContent.trim()]);
    } else if (select?.options) {
      choices = [...select.options].map(option => [option.value, option.text]);
    }
    const seen = new Set();
    return choices.filter(([value]) => {
      if (!value || !value.startsWith(prefix) || seen.has(value)) return false;
      seen.add(value);
      return true;
    }).slice(0, 5).map(([value, name]) => {
      const node = document.createElement("div");
      node.setAttribute("role", "option");
      node.setAttribute("aria-selected", "false");
      node.dataset.value = head + value + " ";
      const code = document.createElement("code");
      code.textContent = key + ":" + value;
      node.append(code, name);
      return node;
    });
  }

  function bindSuggestions(form, viewerHeaders, input) {
    const picker = input.dataset.complete;
    const list = input.closest(".find-bar, .find-actor")?.querySelector(".find-suggestions");
    if (!list || !form.elements.csrf || form.closest("[data-no-suggestions]")) return;
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-expanded", "false");
    input.setAttribute("aria-autocomplete", "list");
    input.setAttribute("aria-controls", list.id);
    let current = -1;
    let timer, pending;
    const close = () => {
      clearTimeout(timer);
      pending?.abort();
      list.hidden = true;
      list.replaceChildren();
      input.setAttribute("aria-expanded", "false");
      input.removeAttribute("aria-activedescendant");
      current = -1;
    };
    const show = options => {
      if (document.activeElement !== input || !options.length) return;
      list.replaceChildren(...options);
      [...list.children].forEach((item, i) => { item.id = list.id + "-" + i; });
      list.hidden = false;
      input.setAttribute("aria-expanded", "true");
    };
    function suggest(event) {
      close();
      if (event.isComposing || !enabled("suggest")) return;
      const value = input.value;
      if (!picker && value.includes(":")) {
        show(completions(form, value));
        return;
      }
      const start = picker ? value.lastIndexOf(",") + 1 : 0;
      const q = value.slice(start).trim();
      if (q.length < 3 || q.length > 128 || /[:/?&#=]/.test(q.slice(1)) ||
          (!picker && (form.querySelector(".find-chip:not([data-search-setting-kind]), [data-search-setting-kind][aria-current]") || form.dataset.changedFilters))) return;
      const body = new URLSearchParams({csrf: form.elements.csrf.value, q, scope: picker || form.elements.scope.value});
      timer = setTimeout(async () => {
        const request = new AbortController();
        pending = request;
        try {
          const response = await fetch("/web/search/suggestions", {
            method: "POST", signal: request.signal, body, redirect: "error",
            cache: "no-store", headers: viewerHeaders(),
          });
          if (!response.ok) return;
          const html = await response.text();
          if (request.signal.aborted || !input.isConnected || value !== input.value) return;
          const doc = new DOMParser().parseFromString(html, "text/html");
          const options = [...doc.body.querySelectorAll(":scope > [role=option][data-target]")];
          if (picker) {
            for (const row of options) {
              if (row.dataset.handle) row.dataset.value = (start ? value.slice(0, start) + " " : "") + row.dataset.handle;
            }
          }
          show(options.filter(row => !picker || row.dataset.value));
        } catch { /* Typing and submitting never depend on suggestions. */ }
      }, 140);
    }
    function choose(node) {
      if (node?.dataset.value) {
        input.value = node.dataset.value;
        input.focus();
        input.dispatchEvent(new Event("input", {bubbles: true}));
      } else if (node?.dataset.target) {
        const url = new URL(node.dataset.target, location.origin);
        if (url.origin === location.origin) location.assign(url.href);
      }
      close();
    }
    input.addEventListener("keydown", event => {
      if (event.isComposing || list.hidden) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      } else if (event.key === "Enter" && current >= 0) {
        event.preventDefault();
        choose(list.children[current]);
      } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        event.preventDefault();
        const count = list.children.length;
        const next = event.key === "ArrowDown" ? current + 1 : current < 0 ? count - 1 : current - 1;
        current = (next + count) % count;
        [...list.children].forEach((node, i) => node.setAttribute("aria-selected", String(i === current)));
        const selected = list.children[current];
        input.setAttribute("aria-activedescendant", selected.id);
        selected.scrollIntoView({block: "nearest"});
      }
    });
    input.addEventListener("input", suggest);
    input.addEventListener("blur", close);
    form.addEventListener("submit", close);
    list.addEventListener("pointerdown", event => event.preventDefault());
    list.addEventListener("click", event => choose(event.target.closest("[role=option]")));
  }

  function bindForm(form, viewerHeaders) {
    if (form.dataset.ready) return;
    form.dataset.ready = "1";
    const filters = form.querySelector(".find-filters");
    const cancel = form.querySelector("[data-search-cancel]");
    const menu = form.querySelector("[data-search-menu]");
    const markEdited = event => {
      form.dataset.edited = "1";
      if (filters?.contains(event.target)) form.dataset.changedFilters = "1";
    };
    form.addEventListener("input", markEdited);
    form.addEventListener("change", markEdited);
    form.querySelector("[data-search-sort]")?.addEventListener("change", () => form.requestSubmit());
    if (cancel) {
      cancel.hidden = false;
      cancel.addEventListener("click", () => {
        const text = form.elements.q.value;
        form.reset();
        form.elements.q.value = text;
        delete form.dataset.changedFilters;
        if (form.elements.q.defaultValue === text) delete form.dataset.edited;
        filters.open = false;
        filters.querySelector("summary").focus();
      });
    }
    const save = form.querySelector(".find-save");
    save?.addEventListener("toggle", () => {
      if (save.open && filters) filters.open = false;
    });
    filters?.addEventListener("toggle", () => {
      if (filters.open && save) save.open = false;
    });
    form.elements.search_label?.addEventListener("keydown", event => {
      if (event.key === "Enter" && !event.isComposing) {
        event.preventDefault();
        form.requestSubmit(save.querySelector("button[type=submit]"));
      }
    });
    form.addEventListener("keydown", event => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (menu?.open) {
        event.preventDefault();
        menu.open = false;
        menu.querySelector("summary").focus();
      } else if (save?.open) {
        event.preventDefault();
        save.open = false;
        save.querySelector("summary").focus();
      } else if (filters?.open) {
        event.preventDefault();
        cancel?.click();
      }
    });
    form.addEventListener("focusout", event => {
      if (menu?.open && !menu.contains(event.relatedTarget)) menu.open = false;
    });
    form.addEventListener("submit", event => {
      const status = form.querySelector(".find-lookup");
      if (status && !event.submitter?.name && /^(https?:\/\/|[@!]?[^ @]+@[^ @]+$)/i.test(form.elements.q.value.trim())) status.hidden = false;
    });
    for (const input of form.querySelectorAll('.find-input [name=q], input[data-complete]')) {
      bindSuggestions(form, viewerHeaders, input);
    }
  }

  // A disabled feature can hide the requested control several levels deep.
  // Walk the dependency chain without changing values or submitting anything.
  let highlighted;
  let notice;
  function revealSetting() {
    const hash = location.hash.slice(1);
    const target = /^(setting-|content-links$|music-history-(seconds|percent)$)/.test(hash) ? document.getElementById(hash) : null;
    const pushForm = target?.closest("[data-push-alerts]");
    let item = pushForm?.closest("[hidden]") ? document.getElementById("setting-push-intro") : target;
    const visited = new Set();
    while (item && item.closest(".is-collapsed") && !visited.has(item)) {
      visited.add(item);
      const hidden = item.closest(".is-collapsed");
      const scope = hidden.closest("[data-settings-deps]");
      const name = hidden.dataset.showWhen?.split(/[|=!]/)[0]?.trim();
      const control = name && scope?.querySelector('[name="' + CSS.escape(name) + '"]:not([type=hidden])');
      item = control && (control.closest('[id^="setting-"], label') || control);
    }
    if (highlighted === item) return;
    highlighted?.classList.remove("setting-found");
    notice?.remove();
    highlighted = item;
    if (!item || item.closest(".is-collapsed")) return;
    for (let parent = item.closest("details"); parent; parent = parent.parentElement?.closest("details")) parent.open = true;
    item.classList.add("setting-found");
    notice = document.createElement("div");
    notice.className = item === target ? "visually-hidden" : "setting-prerequisite";
    notice.setAttribute("role", "status");
    notice.textContent = window.plamenuText(item === target ? "browser-search-found" : pushForm ? "browser-search-push" : "browser-search-prerequisite");
    item.before(notice);
    // Native focus on a label varies by engine. Put the keyboard on
    // the editable control when possible, never on an action button.
    const selector = "input:is([type=checkbox],[type=text],[type=range],[type=number]),select,textarea";
    const control = item.matches(selector) ? item : item.querySelector(selector);
    const focus = control && !control.disabled && !control.closest("[hidden],.is-collapsed") ? control : item;
    if (focus === item && !item.matches(selector)) item.tabIndex = -1;
    // Let native fragment positioning finish before taking keyboard focus.
    // Mobile WebKit can clear an earlier focus on the first painted frame.
    const previous = document.activeElement;
    const position = () => requestAnimationFrame(() => requestAnimationFrame(() => {
      if (item !== highlighted || !item.isConnected ||
          (document.activeElement !== document.body && document.activeElement !== previous &&
           !item.contains(document.activeElement))) return;
      focus.focus({preventScroll: true});
      item.scrollIntoView({block: "center", behavior: "instant"});
    }));
    if (document.readyState === "complete") position();
    else window.addEventListener("load", position, {once: true});
  }

  // The browser stores only a viewer-scoped row id and its label. A column
  // always asks the server to replay that id with the current permissions.
  const columnKey = () => "plamenu.home-columns.v1." + document.body.dataset.viewer;
  const columnPath = id => "/search?saved=" + id + "&home=1";
  function setPinned(id, name, remove) {
    const key = columnKey();
    const path = columnPath(id);
    const config = JSON.parse(localStorage.getItem(key) || "{}");
    if (remove && !config.columns?.some(row => row?.path === path)) return true;
    if (!Array.isArray(config.columns)) config.columns = [{path:"/"}];
    config.columns = config.columns.filter(row => row?.path !== path);
    if (!remove) {
      if (config.columns.length >= 12) return false;
      config.enabled = true;
      config.columns.splice(1, 0, { path, title: name });
    }
    localStorage.setItem(key, JSON.stringify(config));
    return true;
  }

  function recentSearches(page, remember) {
    const key = preferenceKey("recent");
    const panel = page.querySelector(".find-history");
    const toggle = page.querySelector("[data-history-enable]");
    if (!toggle) return;
    try {
      toggle.checked = localStorage.getItem(preferenceKey("history")) === "on";
      const valid = text => typeof text === "string" && /^[\p{L}\p{N} ]{1,100}$/u.test(text);
      const stored = JSON.parse(localStorage.getItem(key) || "[]");
      let terms = Array.isArray(stored) && toggle.checked ? stored.filter(valid).slice(0,10) : [];
      const render = () => {
        if (terms.length) localStorage.setItem(key, JSON.stringify(terms));
        else localStorage.removeItem(key);
        if (!panel) return;
        panel.hidden = !terms.length;
        const list = panel.querySelector(".find-history__list");
        const clear = panel.querySelector("[data-history-clear]");
        list.replaceChildren();
        terms.forEach((term, index) => {
          const row = document.createElement("div");
          const link = document.createElement("a");
          link.href = "/search?" + new URLSearchParams({q: term});
          link.setAttribute("data-search-link", "");
          link.textContent = term;
          const remove = document.createElement("button");
          remove.type = "button";
          remove.className = "button--quiet";
          remove.setAttribute("aria-label", panel.dataset.forget + " · " + term);
          remove.textContent = "×";
          remove.addEventListener("click", () => {
            terms.splice(index, 1);
            render();
            (list.children[Math.min(index, terms.length - 1)]?.querySelector("button") || page.querySelector("input[name=q]"))?.focus();
          });
          row.append(link, remove);
          list.append(row);
        });
        clear.hidden = !terms.length;
        clear.onclick = () => {
          terms = [];
          render();
          page.querySelector("input[name=q]")?.focus();
        };
      };
      const text = page.dataset.recent;
      if (remember && toggle.checked && valid(text)) terms = [text, ...terms.filter(t => t !== text)].slice(0, 10);
      if (panel || (remember && toggle.checked && valid(text))) render();
      toggle.disabled = false;
      toggle.addEventListener("change", () => {
        try {
          localStorage.setItem(preferenceKey("history"), toggle.checked ? "on" : "off");
          if (!toggle.checked) { terms = []; render(); }
        } catch { toggle.checked = false; toggle.disabled = true; }
      });
    } catch { toggle.disabled = true; }
  }

  function savedSearches(page) {
    if (!document.body.dataset.viewer || page.dataset.searchBound) return;
    page.dataset.searchBound = "1";
    const removed = page.querySelector(":scope > [data-search-removed]")?.dataset.searchRemoved;
    const buttons = page.querySelectorAll("[data-search-pin]");
    const pinned = new Set();
    try {
      if (removed) setPinned(removed, "", true);
      if (buttons.length) {
        const config = JSON.parse(localStorage.getItem(columnKey()) || "{}");
        if (config.enabled === true && Array.isArray(config.columns)) {
          for (const item of config.columns) pinned.add(item?.path);
        }
      }
    } catch { /* Storage blocked. A manual attempt gets a localized error. */ }
    buttons.forEach(button => {
      const row = button.parentNode;
      const home = row.querySelector(".find-home-link");
      if (pinned.has(columnPath(button.dataset.searchPin))) {
        home.hidden = false;
        return;
      }
      button.hidden = false;
      button.addEventListener("click", () => {
        const status = row.querySelector("[role=status]");
        try {
          if (!setPinned(button.dataset.searchPin, button.dataset.name, false)) {
            status.textContent = button.dataset.full;
            return;
          }
          status.textContent = button.dataset.added;
          home.hidden = false;
          button.hidden = true;
          home.focus();
        } catch { status.textContent = button.dataset.failed; }
      });
    });
    recentSearches(page, !page.closest(".home-pane"));
  }

  window.plamenuSearch = (root, viewerHeaders) => {
    if (root.matches?.("[data-search-page]")) savedSearches(root);
    else root.querySelectorAll("[data-search-page]").forEach(savedSearches);
    root.querySelectorAll("[data-search-form]").forEach(form => bindForm(form, viewerHeaders));
    root.querySelectorAll(".find-preferences:not([data-bound])").forEach(prefs => {
      prefs.dataset.bound = "1";
      prefs.querySelectorAll("[data-search-pref]").forEach(input => {
        const name = input.dataset.searchPref;
        input.disabled = false;
        input.checked = enabled(name);
        input.addEventListener("change", () => {
          try { localStorage.setItem(preferenceKey(name), input.checked ? "on" : "off"); }
          catch { input.checked = enabled(name); input.disabled = true; }
        });
      });
    });
    if (root === document || root.matches?.("main")) revealSetting();
  };
  document.addEventListener("plamenu:push-visibility", revealSetting);
  window.addEventListener("hashchange", revealSetting);
  window.addEventListener("pageshow", () => {
    document.querySelectorAll(".find-lookup").forEach(el => { el.hidden = true; });
    document.querySelectorAll(".find-chip[data-removing]").forEach(el => el.removeAttribute("data-removing"));
  });
  document.addEventListener("change", event => {
    if (event.target.closest("[data-settings-deps]") && location.hash) revealSetting();
  });
  document.addEventListener("click", event => {
    document.querySelectorAll("[data-search-menu][open]").forEach(menu => {
      if (!menu.contains(event.target)) menu.open = false;
    });
    if (event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
    const chip = event.target.closest(".find-chip[data-search-link]:not([data-search-setting-kind])");
    if (chip) {
      chip.dataset.removing = "";
      // Reset if the reader stops the navigation in the browser.
      setTimeout(() => chip.removeAttribute("data-removing"), 3000);
    }
    const link = event.target.closest("[data-search-scope], [data-search-setting-kind]");
    const form = link?.closest("[data-search-page]")?.querySelector(".find-form");
    if (!form || (!form.dataset.edited && form.elements.q.value === form.elements.q.defaultValue)) return;
    event.preventDefault();
    if (link.hasAttribute("data-search-setting-kind")) {
      form.elements.namedItem("f.kind").value = link.dataset.searchSettingKind;
      form.requestSubmit();
      return;
    }
    const requested = document.createElement("input");
    requested.type = "hidden";
    requested.name = "requested";
    requested.value = link.dataset.searchScope;
    form.append(requested);
    form.requestSubmit();
    requested.remove();
  }, true);
  document.addEventListener("keydown", event => {
    if (event.key !== "/" || event.defaultPrevented || event.isComposing || event.repeat ||
        event.ctrlKey || event.altKey || event.metaKey || event.shiftKey ||
        !document.body.dataset.viewer || !enabled("shortcut") || event.target.isContentEditable ||
        event.target.closest("input,textarea,select,button,[role=textbox],[contenteditable],dialog,[data-compose],video,audio") ||
        document.querySelector("dialog[open], [data-drawer][open]")) return;
    const input = [...document.querySelectorAll(".find-form input[name=q], .follow-list-search input[name=q]")].find(el => el.getClientRects().length);
    if (input) {
      event.preventDefault();
      input.focus();
      input.select();
    } else if (document.querySelector('a[href="/search"]') && !document.querySelector("[data-edited]")) {
      event.preventDefault();
      location.assign("/search");
    }
  });
})();
