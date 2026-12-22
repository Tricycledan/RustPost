document.documentElement.classList.add("js-enabled");

const settingsSearch = document.querySelector('#settings-search');
if (settingsSearch) {
  settingsSearch.closest(".settings-search").hidden = false;
  settingsSearch.addEventListener("input", () => {
    const query = settingsSearch.value.trim().toLocaleLowerCase();
    let count = 0;
    document.querySelectorAll(".deep-settings-field").forEach((field) => {
      field.hidden = !field.textContent.toLocaleLowerCase().includes(query);
      if (!field.hidden) count += 1;
    });
    document.querySelectorAll(".deep-settings-group").forEach((group) => {
      group.hidden = !Array.from(group.querySelectorAll(".deep-settings-field")).some((field) => !field.hidden);
    });
    document.querySelector('#settings-search-status').textContent = `${count} settings found`;
  });
  document.querySelectorAll(".settings-category-nav a").forEach((link) => {
    link.addEventListener("click", () => {
      settingsSearch.value = "";
      settingsSearch.dispatchEvent(new Event("input"));
    });
  });
}

function cardInteractiveTarget(target) {
  if (!(target instanceof Element)) {
    return null;
  }
  return target.closest('a,button,input,textarea,select,label,form,[role="button"],[data-youtube-preview]');
}

document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const formCard = event.target.closest("[data-card-form]");
  if (formCard && !cardInteractiveTarget(event.target)) {
    const form = document.getElementById(formCard.getAttribute("data-card-form"));
    if (form instanceof HTMLFormElement) {
      event.preventDefault();
      if (form.requestSubmit) {
        form.requestSubmit();
      } else {
        form.submit();
      }
      return;
    }
  }
  const card = event.target.closest("[data-card-href]");
  if (!card || cardInteractiveTarget(event.target)) {
    return;
  }
  window.location.assign(card.getAttribute("data-card-href"));
});

function safeYoutubeEmbedSrc(value) {
  try {
    const url = new URL(value);
    if (url.protocol !== "https:" || url.hostname !== "www.youtube-nocookie.com" || !url.pathname.startsWith("/embed/")) {
      return null;
    }
    url.searchParams.set("autoplay", "1");
    url.searchParams.set("rel", "0");
    return url.toString();
  } catch (_error) {
    return null;
  }
}

function activateYoutubePreview(link) {
  const card = link.closest("[data-youtube-preview]");
  const player = card ? card.querySelector("[data-youtube-player]") : null;
  if (!card || !player || player.querySelector("iframe")) {
    return;
  }
  const src = safeYoutubeEmbedSrc(link.getAttribute("data-youtube-embed-src") || "");
  if (!src) {
    return;
  }
  const iframe = document.createElement("iframe");
  iframe.className = "youtube-iframe";
  iframe.src = src;
  iframe.title = link.getAttribute("data-youtube-title") || "YouTube video";
  iframe.loading = "lazy";
  // YouTube requires client identity; send only our origin, never the post URL.
  iframe.referrerPolicy = "strict-origin-when-cross-origin";
  iframe.allow = "accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture; web-share";
  iframe.setAttribute("allowfullscreen", "");
  iframe.setAttribute("sandbox", "allow-scripts allow-same-origin allow-presentation");
  player.hidden = false;
  player.append(iframe);
  card.classList.add("youtube-preview-playing");
}

document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const link = event.target.closest("[data-youtube-play]");
  if (!link) {
    return;
  }
  event.preventDefault();
  activateYoutubePreview(link);
});

document.addEventListener("keydown", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  if (event.key === "Enter" && event.target === event.target.closest("[data-card-form]")) {
    const form = document.getElementById(event.target.getAttribute("data-card-form"));
    if (form instanceof HTMLFormElement) {
      event.preventDefault();
      if (form.requestSubmit) {
        form.requestSubmit();
      } else {
        form.submit();
      }
      return;
    }
  }
  if (event.key !== "Enter" || event.target !== event.target.closest("[data-card-href]")) {
    return;
  }
  window.location.assign(event.target.getAttribute("data-card-href"));
});

document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const backLink = event.target.closest("[data-history-back]");
  if (!backLink || window.history.length <= 1) {
    return;
  }
  event.preventDefault();
  window.history.back();
});

document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-password-toggle]");
  if (!button) {
    return;
  }
  const input = document.getElementById(button.getAttribute("data-password-toggle"));
  if (!input) {
    return;
  }
  const show = input.type === "password";
  input.type = show ? "text" : "password";
  button.textContent = show ? "Hide" : "Show";
  button.setAttribute("aria-label", show ? "Hide password" : "Show password");
});

// The download is made from the phrase already on the page, so the server keeps
// no copy. A blob URL also keeps the phrase out of the download history.
document.querySelectorAll("[data-recovery-download]").forEach((control) => {
  const phrase = document.getElementById("recovery-phrase");
  control.hidden = false;
  control.querySelector("button").addEventListener("click", () => {
    const file = new Blob([phrase.textContent], { type: "text/plain;charset=utf-8" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(file);
    link.download = "recovery-phrase.txt";
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(link.href), 10000);
  });
});

// Matches Phrase::parse on the server, so a file gives the same result as pasting
// its text: Unicode white space, ASCII capitals and the size the form would send.
// TextDecoder drops one leading byte order mark. Returns null for anything else.
const recoveryPhraseMaxBytes = 1024;
function readRecoveryPhrase(bytes, words) {
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch (_err) {
    return null;
  }
  const submitted = text.replace(/\r\n?|\n/g, "\r\n");
  if (new TextEncoder().encode(submitted).length > recoveryPhraseMaxBytes) {
    return null;
  }
  const phrase = text
    .split(/\p{White_Space}+/u)
    .filter(Boolean)
    .map((word) => word.replace(/[A-Z]/g, (letter) => letter.toLowerCase()));
  return phrase.length === 12 && phrase.every((word) => words.has(word)) ? phrase.join(" ") : null;
}

document.querySelectorAll("[data-recovery-file]").forEach((control) => {
  const input = control.querySelector("input[type=file]");
  const status = control.querySelector("[data-recovery-file-status]");
  const target = document.getElementById("recovery_phrase");
  const words = new Set(control.querySelector("template").content.textContent.trim().split(/\s+/));
  control.hidden = false;
  input.addEventListener("change", async () => {
    const file = input.files[0];
    if (!file) {
      return;
    }
    // Two unsuitable files in a row must both be announced.
    status.textContent = "";
    let phrase = null;
    try {
      // Three more bytes leave room for a byte order mark.
      phrase = file.size <= recoveryPhraseMaxBytes + 3 ? readRecoveryPhrase(await file.arrayBuffer(), words) : null;
    } catch (_err) {
      // An unreadable file gets the same message as an unsuitable one.
    }
    // Clear the picker so the same file can be chosen again after a correction.
    input.value = "";
    if (phrase === null) {
      status.textContent = "That file doesn't contain a 12-word RustPost recovery phrase. The box above has not changed.";
      return;
    }
    target.value = phrase;
    status.textContent = "Recovery phrase loaded into the box above.";
  });
});

const mobileNavMore = document.querySelector(".mobile-nav-more");
if (mobileNavMore) {
  document.addEventListener("click", (event) => {
    if (mobileNavMore.open && !mobileNavMore.contains(event.target)) {
      mobileNavMore.open = false;
    }
  });
  mobileNavMore.addEventListener("keydown", (event) => {
    if (mobileNavMore.open && event.key === "Escape") {
      event.preventDefault();
      mobileNavMore.open = false;
      mobileNavMore.querySelector("summary").focus();
    }
  });
}

function closeRepostMenus(except, restoreFocus) {
  document.querySelectorAll("[data-repost-menu]").forEach((menu) => {
    if (menu === except) {
      return;
    }
    const button = document.querySelector(`[aria-controls="${menu.id}"]`);
    const shouldRestoreFocus = restoreFocus && menu.contains(document.activeElement);
    menu.hidden = true;
    if (button) {
      button.setAttribute("aria-expanded", "false");
      if (shouldRestoreFocus) {
        button.focus();
      }
    }
  });
}

function openRepostMenu(button) {
  const menu = document.getElementById(button.getAttribute("aria-controls"));
  if (!menu) {
    return;
  }
  closeRepostMenus(menu, false);
  menu.hidden = false;
  button.setAttribute("aria-expanded", "true");
  const firstItem = menu.querySelector('[role="menuitem"]');
  if (firstItem) {
    firstItem.focus();
  }
}

document.addEventListener("pointerdown", (event) => {
  const button = event.target.closest("[data-repost-menu-button]");
  if (!button) {
    return;
  }
  const timer = window.setTimeout(() => {
    button.dataset.longPressOpen = "true";
    openRepostMenu(button);
  }, 450);
  button.dataset.longPressTimer = String(timer);
});

document.addEventListener("pointerup", (event) => {
  const button = event.target.closest("[data-repost-menu-button]");
  if (!button || !button.dataset.longPressTimer) {
    return;
  }
  window.clearTimeout(Number.parseInt(button.dataset.longPressTimer, 10));
  delete button.dataset.longPressTimer;
});

document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-repost-menu-button]");
  if (button && button.dataset.longPressOpen === "true") {
    event.preventDefault();
    event.stopPropagation();
    delete button.dataset.longPressOpen;
    return;
  }
  if (!event.target.closest("[data-repost-control]")) {
    closeRepostMenus(null, false);
  }
});

document.addEventListener("keydown", (event) => {
  const button = event.target.closest("[data-repost-menu-button]");
  if (button && (event.key === "ArrowDown" || event.key === "F10")) {
    event.preventDefault();
    openRepostMenu(button);
    return;
  }
  if (event.key === "Escape") {
    closeRepostMenus(null, true);
  }
});

const CHARACTER_COUNTER_CLASSES = [
  "character-counter-normal",
  "character-counter-warning",
  "character-counter-danger"
];

function characterCounterFor(textarea) {
  const counter = document.querySelector(`[data-character-counter="${textarea.id}"]`);
  return counter;
}

function characterCounterClass(remaining) {
  if (remaining <= 10) {
    return "character-counter-danger";
  }
  if (remaining <= 50) {
    return "character-counter-warning";
  }
  return "character-counter-normal";
}

function updateComposerSubmit(textarea, remaining) {
  const form = textarea.closest("form");
  if (form?.dataset.enhance === "post-create") {
    return;
  }
  const submit = form ? form.querySelector('button[type="submit"]') : null;
  if (!submit) {
    return;
  }
  submit.disabled = remaining < 0;
}

function updateComposerCount(textarea) {
  const counter = characterCounterFor(textarea);
  if (!counter) {
    return;
  }
  const max = Number.parseInt(textarea.getAttribute("data-character-limit") || "0", 10);
  if (!Number.isFinite(max)) {
    return;
  }
  const length = Array.from(textarea.value).length;
  const remaining = max - length;
  counter.textContent = `${remaining} remaining`;
  counter.classList.remove(...CHARACTER_COUNTER_CLASSES);
  counter.classList.add(characterCounterClass(remaining));
  updateComposerSubmit(textarea, remaining);
}

function initializeComposerCounters(root) {
  if (root.matches && root.matches("textarea[data-character-limit]")) {
    updateComposerCount(root);
  }
  if (root.querySelectorAll) {
    root.querySelectorAll("textarea[data-character-limit]").forEach(updateComposerCount);
  }
}

const mentionStates = new WeakMap();
const MENTION_DEBOUNCE_MS = 120;

function mentionStateFor(textarea) {
  let state = mentionStates.get(textarea);
  if (state) {
    return state;
  }
  const menu = document.getElementById(textarea.getAttribute("aria-controls"));
  if (!menu) {
    return null;
  }
  state = {
    textarea,
    menu,
    items: [],
    activeIndex: -1,
    atIndex: -1,
    fragment: "",
    requestId: 0,
    timer: 0,
    controller: null
  };
  mentionStates.set(textarea, state);
  return state;
}

function mentionContext(textarea) {
  if (textarea.selectionStart !== textarea.selectionEnd) {
    return null;
  }
  const cursor = textarea.selectionStart;
  const before = textarea.value.slice(0, cursor);
  const atIndex = before.lastIndexOf("@");
  if (atIndex < 0) {
    return null;
  }
  const preceding = atIndex > 0 ? before.charAt(atIndex - 1) : "";
  if (preceding && /[A-Za-z0-9_@.-]/.test(preceding)) {
    return null;
  }
  const fragment = before.slice(atIndex + 1);
  if (!/^[A-Za-z0-9_-]*$/.test(fragment)) {
    return null;
  }
  return { atIndex, fragment };
}

function closeMentionMenu(textarea) {
  const state = mentionStateFor(textarea);
  if (!state) {
    return;
  }
  state.requestId++;
  if (state.timer) {
    window.clearTimeout(state.timer);
    state.timer = 0;
  }
  if (state.controller) {
    state.controller.abort();
    state.controller = null;
  }
  state.items = [];
  state.activeIndex = -1;
  state.atIndex = -1;
  state.fragment = "";
  state.menu.hidden = true;
  state.menu.textContent = "";
  textarea.setAttribute("aria-expanded", "false");
  textarea.removeAttribute("aria-activedescendant");
}

function setActiveMention(state, index) {
  if (state.items.length === 0) {
    state.activeIndex = -1;
    state.textarea.removeAttribute("aria-activedescendant");
    return;
  }
  state.activeIndex = (index + state.items.length) % state.items.length;
  state.menu.querySelectorAll("[role='option']").forEach((option, optionIndex) => {
    const selected = optionIndex === state.activeIndex;
    option.setAttribute("aria-selected", selected ? "true" : "false");
    if (selected) {
      state.textarea.setAttribute("aria-activedescendant", option.id);
      option.scrollIntoView({ block: "nearest" });
    }
  });
}

function selectMention(textarea, index) {
  const state = mentionStateFor(textarea);
  if (!state || index < 0 || index >= state.items.length) {
    return;
  }
  const context = mentionContext(textarea);
  if (!context || context.atIndex !== state.atIndex) {
    closeMentionMenu(textarea);
    return;
  }
  const username = state.items[index].username;
  const start = state.atIndex;
  const end = textarea.selectionStart;
  const suffix = textarea.value.slice(end);
  const needsSpace = suffix.length === 0 || /^[A-Za-z0-9_@#-]/.test(suffix);
  const replacement = `@${username}${needsSpace ? " " : ""}`;
  textarea.value = `${textarea.value.slice(0, start)}${replacement}${suffix}`;
  const cursor = start + replacement.length;
  textarea.setSelectionRange(cursor, cursor);
  closeMentionMenu(textarea);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
  textarea.focus();
}

function renderMentionSuggestions(state, suggestions) {
  state.items = suggestions;
  state.menu.textContent = "";
  if (suggestions.length === 0) {
    closeMentionMenu(state.textarea);
    return;
  }
  suggestions.forEach((suggestion, index) => {
    const option = document.createElement("button");
    option.type = "button";
    option.className = "mention-option";
    option.id = `${state.menu.id}-option-${index}`;
    option.setAttribute("role", "option");
    option.setAttribute("aria-selected", "false");
    option.dataset.username = suggestion.username;
    const name = document.createElement("span");
    name.className = "mention-name";
    name.textContent = suggestion.display_name || suggestion.username;
    const handle = document.createElement("span");
    handle.className = "mention-handle";
    handle.textContent = `@${suggestion.username}`;
    option.append(name, handle);
    option.addEventListener("pointerdown", (event) => {
      event.preventDefault();
      selectMention(state.textarea, index);
    });
    option.addEventListener("mouseenter", () => setActiveMention(state, index));
    state.menu.append(option);
  });
  state.menu.hidden = false;
  state.textarea.setAttribute("aria-expanded", "true");
  setActiveMention(state, 0);
}

function requestMentionSuggestions(textarea) {
  const state = mentionStateFor(textarea);
  const context = mentionContext(textarea);
  if (!state || !context || !window.fetch) {
    closeMentionMenu(textarea);
    return;
  }
  state.atIndex = context.atIndex;
  state.fragment = context.fragment;
  if (state.timer) {
    window.clearTimeout(state.timer);
  }
  state.timer = window.setTimeout(async () => {
    state.timer = 0;
    if (state.controller) {
      state.controller.abort();
    }
    const requestId = state.requestId + 1;
    state.requestId = requestId;
    state.controller = window.AbortController ? new AbortController() : null;
    try {
      const response = await fetch(`/mentions?q=${encodeURIComponent(context.fragment)}`, {
        headers: { "Accept": "application/json" },
        credentials: "same-origin",
        signal: state.controller ? state.controller.signal : undefined
      });
      if (!response.ok || requestId !== state.requestId) {
        return;
      }
      const suggestions = await response.json();
      const current = mentionContext(textarea);
      if (requestId !== state.requestId || !current || current.atIndex !== context.atIndex || current.fragment !== context.fragment) {
        return;
      }
      renderMentionSuggestions(state, Array.isArray(suggestions) ? suggestions : []);
    } catch (error) {
      if (requestId === state.requestId && error.name !== "AbortError") {
        closeMentionMenu(textarea);
      }
    }
  }, MENTION_DEBOUNCE_MS);
}

function initializeMentionAutocomplete(root) {
  if (root.matches && root.matches("textarea[data-mention-autocomplete]")) {
    mentionStateFor(root);
  }
  if (root.querySelectorAll) {
    root.querySelectorAll("textarea[data-mention-autocomplete]").forEach(mentionStateFor);
  }
}

document.addEventListener("input", (event) => {
  const textarea = event.target.closest("textarea[data-character-limit]");
  if (textarea) {
    updateComposerCount(textarea);
    const error = textarea.form?.querySelector('[data-field-error="text"]:not([hidden])');
    if (error) {
      clearFieldError(textarea, error);
    }
  }
  const mentionTextarea = event.target.closest("textarea[data-mention-autocomplete]");
  if (mentionTextarea) {
    requestMentionSuggestions(mentionTextarea);
  }
});

document.addEventListener("keydown", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const textarea = event.target.closest("textarea[data-mention-autocomplete]");
  if (!textarea) {
    return;
  }
  const state = mentionStateFor(textarea);
  if (!state || state.menu.hidden) {
    return;
  }
  if (event.key === "ArrowDown") {
    event.preventDefault();
    setActiveMention(state, state.activeIndex + 1);
  } else if (event.key === "ArrowUp") {
    event.preventDefault();
    setActiveMention(state, state.activeIndex - 1);
  } else if (event.key === "Enter" || (event.key === "Tab" && !event.shiftKey)) {
    event.preventDefault();
    selectMention(textarea, state.activeIndex);
  } else if (event.key === "Escape") {
    event.preventDefault();
    closeMentionMenu(textarea);
  }
});

document.addEventListener("focusout", (event) => {
  if (event.target.matches("textarea[data-mention-autocomplete]")) {
    closeMentionMenu(event.target);
  }
});

document.addEventListener("click", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  document.querySelectorAll("textarea[data-mention-autocomplete]").forEach((textarea) => {
    const state = mentionStateFor(textarea);
    if (state && event.target !== textarea && !state.menu.contains(event.target)) {
      closeMentionMenu(textarea);
    }
  });
});

initializeComposerCounters(document);
initializeMentionAutocomplete(document);
window.addEventListener("pageshow", () => initializeComposerCounters(document));
window.requestAnimationFrame(() => initializeComposerCounters(document));
if (window.MutationObserver) {
  new MutationObserver((mutations) => {
    mutations.forEach((mutation) => {
      mutation.addedNodes.forEach((node) => {
        initializeComposerCounters(node);
        initializeMentionAutocomplete(node);
      });
    });
  }).observe(document.documentElement, { childList: true, subtree: true });
}

function mediaSummary(input) {
  if (!input.files || input.files.length === 0) {
    return "";
  }
  if (input.files.length === 1) {
    return input.files[0].name || "1 media file selected";
  }
  return `${input.files.length} media files selected`;
}

// Browsers often report no type for .md files, so check the name first.
function mayBeImage(file) {
  return !/\.md$/i.test(file.name) && (!file.type || file.type.startsWith("image/"));
}

const SHA256_ROUNDS = new Int32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
]);

// crypto.subtle is missing on plain HTTP sites, so hash in small steps here.
async function sha256(file) {
  const state = new Int32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
  ]);
  const words = new Int32Array(64);
  const rotate = (value, bits) => (value >>> bits) | (value << (32 - bits));
  const update = (bytes) => {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let offset = 0; offset < bytes.length; offset += 64) {
      for (let i = 0; i < 16; i += 1) {
        words[i] = view.getInt32(offset + i * 4);
      }
      for (let i = 16; i < 64; i += 1) {
        const x = words[i - 15];
        const y = words[i - 2];
        words[i] = words[i - 16] + words[i - 7]
          + (rotate(x, 7) ^ rotate(x, 18) ^ (x >>> 3))
          + (rotate(y, 17) ^ rotate(y, 19) ^ (y >>> 10));
      }
      let [a, b, c, d, e, f, g, h] = state;
      for (let i = 0; i < 64; i += 1) {
        const first = (h + (rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25))
          + ((e & f) ^ (~e & g)) + SHA256_ROUNDS[i] + words[i]) | 0;
        const second = ((rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22))
          + ((a & b) ^ (a & c) ^ (b & c))) | 0;
        h = g;
        g = f;
        f = e;
        e = (d + first) | 0;
        d = c;
        c = b;
        b = a;
        a = (first + second) | 0;
      }
      [a, b, c, d, e, f, g, h].forEach((value, i) => { state[i] += value; });
    }
  };
  const step = 1024 * 1024;
  let rest = new Uint8Array(0);
  for (let offset = 0; offset < file.size; offset += step) {
    const bytes = new Uint8Array(await file.slice(offset, offset + step).arrayBuffer());
    if (bytes.length !== Math.min(step, file.size - offset)) {
      throw new Error("file changed while reading");
    }
    const whole = bytes.length - (bytes.length % 64);
    update(bytes.subarray(0, whole));
    rest = bytes.subarray(whole);
  }
  const last = new Uint8Array(rest.length < 56 ? 64 : 128);
  last.set(rest);
  last[rest.length] = 0x80;
  const length = new DataView(last.buffer, last.length - 8);
  length.setUint32(0, Math.floor(file.size / 0x20000000));
  length.setUint32(4, file.size << 3);
  update(last);
  return Array.from(state, word => (word >>> 0).toString(16).padStart(8, "0")).join("");
}

// Return saved descriptions only to files with the same name and contents, as
// the server does. Until a file is checked its field has no name, so an early
// submission leaves the decision to the server.
async function restoreDescriptions(fields, saved, list) {
  const unchecked = [];
  fields.forEach(({ file, text, name }) => {
    // Browsers escape these characters in the submitted file name.
    const fileName = file.name.replace(/\n/g, "%0A").replace(/\r/g, "%0D").replace(/"/g, "%22");
    const candidates = saved.filter(item => item.dataset.fileName === fileName && item.dataset.sha256);
    if (candidates.length === 0) {
      text.name = name;
      return;
    }
    // Typing always wins over a saved description.
    text.addEventListener("input", () => { text.name = name; }, { once: true });
    unchecked.push({ file, text, name, candidates });
  });
  for (const { file, text, name, candidates } of unchecked) {
    let hash;
    try {
      hash = await sha256(file);
    } catch (_) {
      continue;
    }
    // The selection changed while this file was being read.
    if (!text.isConnected) return;
    const match = candidates.find(item => !item.hidden && item.dataset.sha256 === hash);
    if (match && !text.name) {
      text.value = match.querySelector("textarea").value;
      match.hidden = true;
      list.hidden = saved.every(item => item.hidden);
    }
    text.name = name;
  }
}

function updateComposerMedia(input) {
  const form = input.closest("form");
  if (!form) {
    return;
  }
  const hasMedia = !!(input.files && input.files.length > 0);
  const selection = form.querySelector("[data-composer-media-selection]");
  const summary = form.querySelector("[data-composer-media-summary]");
  const nsfw = form.querySelector("[data-composer-nsfw]");
  if (summary) {
    summary.textContent = mediaSummary(input);
  }
  if (selection) {
    selection.hidden = !hasMedia;
    const clear = selection.querySelector("[data-composer-clear-media]");
    if (clear) clear.hidden = !hasMedia;
  }
  if (nsfw && !hasMedia) {
    nsfw.checked = false;
  }
  const descriptions = form.querySelector("[data-image-descriptions]");
  if (descriptions) {
    descriptions.querySelectorAll("img[data-preview-url]").forEach(img => URL.revokeObjectURL(img.dataset.previewUrl));
    descriptions.replaceChildren();
    const savedList = form.querySelector("[data-saved-descriptions]");
    const fields = [];
    Array.from(input.files || []).forEach((file, index) => {
      if (!mayBeImage(file)) return;
      const field = document.createElement("fieldset");
      const legend = document.createElement("legend");
      legend.textContent = `Description for ${file.name}`;
      const image = document.createElement("img");
      image.src = URL.createObjectURL(file);
      image.dataset.previewUrl = image.src;
      image.alt = "Selected image preview";
      image.addEventListener("error", () => { URL.revokeObjectURL(image.src); image.remove(); });
      image.width = 200;
      const label = document.createElement("label");
      label.textContent = "Describe this image for people using screen readers";
      const text = document.createElement("textarea");
      const name = `alt_${index}`;
      if (savedList) {
        fields.push({ file, text, name });
      } else {
        text.name = name;
      }
      text.maxLength = 1000;
      text.rows = 2;
      label.append(text);
      field.append(legend, image, label);
      descriptions.append(field);
    });
    if (savedList) {
      // Unmatched descriptions stay visible so the author can copy them.
      const saved = Array.from(savedList.querySelectorAll("[data-saved-description]"));
      saved.forEach(item => { item.hidden = false; });
      savedList.hidden = false;
      restoreDescriptions(fields, saved, savedList);
    }
  }

}

document.querySelectorAll("input[type=file][data-composer-media]").forEach((input) => {
  updateComposerMedia(input);
  input.addEventListener("change", () => updateComposerMedia(input));
});

document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-composer-clear-media]");
  if (!button) {
    return;
  }
  const form = button.closest("form");
  const input = form ? form.querySelector("input[type=file][data-composer-media]") : null;
  if (!input) {
    return;
  }
  input.value = "";
  updateComposerMedia(input);
  input.focus();
});

function mediaFileName(input) {
  if (!input.files || input.files.length === 0) {
    return "";
  }
  return input.files[0].name || "media file";
}

function setProfileMediaStatus(frame, message) {
  const status = frame.querySelector("[data-profile-media-status]");
  if (status) {
    status.textContent = message;
  }
}

function updateProfileMediaFile(input) {
  const frame = input.closest("[data-profile-media-frame]");
  if (!frame) {
    return;
  }
  const fileName = mediaFileName(input);
  frame.classList.toggle("settings-media-has-file", fileName !== "");
  if (fileName !== "") {
    const remove = frame.querySelector("[data-profile-media-delete]");
    if (remove) {
      remove.checked = false;
      frame.classList.remove("settings-media-removing");
    }
    setProfileMediaStatus(frame, `${fileName} selected`);
  } else {
    setProfileMediaStatus(frame, "");
  }
}

function updateProfileMediaDelete(input) {
  const frame = input.closest("[data-profile-media-frame]");
  if (!frame) {
    return;
  }
  frame.classList.toggle("settings-media-removing", input.checked);
  const file = frame.querySelector("[data-profile-media-file]");
  if (input.checked && file) {
    file.value = "";
    updateProfileMediaFile(file);
    frame.classList.add("settings-media-removing");
  }
  const label = input.getAttribute("aria-label") || "Media";
  setProfileMediaStatus(frame, input.checked ? `${label} selected` : `${label} cancelled`);
}

document.querySelectorAll("[data-profile-media-file]").forEach(updateProfileMediaFile);

document.addEventListener("change", (event) => {
  if (!(event.target instanceof Element)) {
    return;
  }
  const file = event.target.closest("[data-profile-media-file]");
  if (file) {
    updateProfileMediaFile(file);
    return;
  }
  const remove = event.target.closest("[data-profile-media-delete]");
  if (remove) {
    updateProfileMediaDelete(remove);
  }
});

function resetSubmittingForms() {
  document.querySelectorAll('form[data-submitting="true"]').forEach((form) => {
    delete form.dataset.submitting;
    form.removeAttribute("aria-busy");
    form.querySelectorAll('button[aria-disabled="true"]').forEach(button => button.removeAttribute("aria-disabled"));
    form.querySelectorAll("[data-submitter-value]").forEach(input => input.remove());
    form.querySelectorAll("button:disabled").forEach((button) => {
      button.disabled = false;
    });
  });
}

window.addEventListener("pageshow", (event) => {
  const nav = performance.getEntriesByType("navigation")[0];
  const restored = event.persisted || (nav && nav.type === "back_forward");
  if (restored) {
    resetSubmittingForms();
  }
});

const blockDialog = document.querySelector("[data-block-dialog]");
const blockTrigger = document.querySelector("[data-block-trigger]");
if (blockTrigger && typeof blockDialog?.showModal === "function") {
  blockTrigger.addEventListener("click", event => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
      return;
    }
    event.preventDefault();
    blockDialog.showModal();
  });
  blockDialog.querySelector("[data-block-cancel]").addEventListener("click", () => blockDialog.close());
  blockDialog.addEventListener("close", () => blockTrigger.focus());
}

function setButtonState(button, active, label) {
  if (!active && button.hasAttribute("data-remove-only")) {
    button.form?.remove();
    return;
  }
  button.classList.toggle("active", active);
  button.setAttribute("aria-pressed", active ? "true" : "false");
  button.setAttribute("aria-label", label);
  button.setAttribute("title", label);
  const text = button.querySelector("[data-button-label]");
  if (text) {
    text.textContent = label;
  }
}

function clearFieldError(field, error) {
  field.removeAttribute("aria-invalid");
  field.removeAttribute("aria-describedby");
  error.hidden = true;
  error.textContent = "";
}

function clearFormError(form) {
  const existing = form.querySelector("[data-form-error]");
  if (existing) {
    existing.remove();
  }
  form.querySelectorAll('[data-field-error]:not([hidden])').forEach((error) => {
    const field = form.elements.namedItem(error.dataset.fieldError);
    clearFieldError(field, error);
  });
}

function showComposerFieldError(form, name, message) {
  const field = form.elements.namedItem(name);
  const error = [...form.querySelectorAll("[data-field-error]")].find(el => el.dataset.fieldError === name);
  if (!(field instanceof HTMLElement) || !error || typeof message !== "string") {
    return false;
  }
  const details = field.closest("details");
  if (details) {
    details.open = true;
  }
  field.setAttribute("aria-invalid", "true");
  field.setAttribute("aria-describedby", error.id);
  error.hidden = false;
  error.textContent = message;
  field.focus({ preventScroll: true });
  field.scrollIntoView({ block: "center" });
  return true;
}

function showFormError(form, message) {
  clearFormError(form);
  const notice = document.createElement("p");
  notice.className = "notice error";
  notice.setAttribute("role", "alert");
  notice.setAttribute("data-form-error", "");
  notice.textContent = message;
  form.prepend(notice);
  if (form.dataset.enhance === "post-create") {
    notice.tabIndex = -1;
    notice.focus();
  }
}

function enhancedErrorMessage(status) {
  if (status === 503) {
    return "The server is busy. Please wait a moment and try again.";
  }
  if (status === 429) {
    return "Too many requests. Please wait a moment and try again.";
  }
  if (status === 400 || status === 422) {
    return "That submission was rejected. Check the text and any attached media, then try again.";
  }
  if (status === 401 || status === 403) {
    return "That action was refused. Your sign-in may have changed or expired. Save any unsaved text before reloading.";
  }
  return "Something went wrong. Please try again.";
}

function removeUnsavedBookmark(form) {
  const saved = form.closest("[data-bookmarks]");
  const card = form.closest("[data-post-id]");
  if (!saved || !card) {
    return;
  }
  const timeline = card.parentElement;
  const restoreFocus = card.contains(document.activeElement);
  const neighbor = card.nextElementSibling || card.previousElementSibling;
  card.remove();
  if (neighbor) {
    if (restoreFocus) {
      neighbor.querySelector('[data-action-kind="bookmark"]')?.focus();
    }
    return;
  }
  const empty = saved.querySelector("[data-bookmarks-empty]").content.cloneNode(true);
  const heading = empty.querySelector("h2");
  timeline.replaceWith(empty);
  if (restoreFocus) {
    heading.tabIndex = -1;
    heading.focus();
  }
}

function showPublishedPost(form, data) {
  const view = form.closest(".primary-column");
  const query = new URLSearchParams(location.search);
  const paged = ["older", "newer", "before", "after"].some(key => query.has(key));
  if (data.html && view && !paged && !document.getElementById(`post-${data.post_id}`)) {
    let timeline = view.querySelector(".timeline");
    const empty = view.querySelector(".empty-state");
    if (!timeline && empty) {
      timeline = document.createElement("section");
      timeline.className = "timeline";
      timeline.setAttribute("aria-label", "Posts");
      empty.replaceWith(timeline);
    }
    timeline?.insertAdjacentHTML(data.parent_post_id === null ? "afterbegin" : "beforeend", data.html);
    if (data.parent_post_id !== null) {
      view.querySelectorAll(`[data-post-id="${data.parent_post_id}"] [data-count="replies"]`).forEach((node) => {
        const next = Number.parseInt(node.textContent, 10) + 1;
        node.textContent = `${next} ${next === 1 ? "reply" : "replies"}`;
      });
    }
  }
  form.reset();
  form.querySelector("[data-saved-descriptions]")?.remove();
  const key = form.elements.namedItem("post_key");
  key.value = Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, "0")).join("");
  form.querySelectorAll("textarea[data-character-limit]").forEach(updateComposerCount);
  form.querySelectorAll("input[type=file][data-composer-media]").forEach(updateComposerMedia);
  const status = form.querySelector("[data-post-success]");
  const link = document.createElement("a");
  link.href = data.redirect;
  const isReply = data.parent_post_id !== null;
  link.textContent = isReply ? "View reply" : "View post";
  status.hidden = false;
  status.replaceChildren(isReply ? "Reply posted. " : "Post published. ", link);
}

document.addEventListener("submit", async (event) => {
  const form = event.target.closest("form[data-enhance]");
  if (!form || !window.fetch) {
    return;
  }
  event.preventDefault();
  if (form.dataset.submitting === "true") {
    return;
  }
  const submitter = event.submitter;
  const composer = form.dataset.enhance === "post-create";
  clearFormError(form);
  if (composer) {
    form.querySelector("[data-post-success]").hidden = true;
    const text = form.elements.namedItem("text");
    const limit = Number(text.dataset.characterLimit);
    const savesDraft = submitter?.value === "draft" || submitter?.value === "schedule";
    // Publishing trims Unicode whitespace on the server. Drafts keep it.
    const submittedText = savesDraft ? text.value : text.value.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
    if (Array.from(submittedText).length > limit) {
      showComposerFieldError(form, "text", `Use ${limit} characters or fewer.`);
      return;
    }
    if (submitter?.value === "schedule" && !form.elements.namedItem("scheduled_at").value) {
      showComposerFieldError(form, "scheduled_at", "Choose a publication time in UTC.");
      return;
    }
  }
  form.dataset.submitting = "true";
  form.setAttribute("aria-busy", "true");
  submitter?.setAttribute("aria-disabled", "true");
  try {
    const formData = new FormData(form);
    if (submitter?.name) {
      formData.set(submitter.name, submitter.value);
    }
    const body = form.enctype === "multipart/form-data" ? formData : new URLSearchParams(formData);
    const response = await fetch(form.action, {
      method: form.method || "POST",
      body,
      headers: { "Accept": "application/json", "X-RustPost-Enhance": "1" },
      credentials: "same-origin"
    });
    if (!response.ok) {
      if (response.status === 403 && response.headers.get("content-type")?.includes("application/json")) {
        const error = await response.json();
        showFormError(form, error.message || enhancedErrorMessage(response.status));
        return;
      }
      if (composer && response.headers.get("content-type")?.includes("application/json")) {
        const error = await response.json();
        if (error.saved_descriptions) {
          // Keep the live fields until reselection. The server-rendered backup
          // also covers submitting again before file hashing finishes.
          form.querySelector("[data-saved-descriptions]")?.remove();
          form.querySelector("[data-image-descriptions]").insertAdjacentHTML("beforebegin", error.saved_descriptions);
          form.querySelector("[data-saved-descriptions]").hidden = true;
        }
        if (!showComposerFieldError(form, error.field, error.message)) {
          showFormError(form, error.message || enhancedErrorMessage(response.status));
        }
        return;
      }
      showFormError(form, enhancedErrorMessage(response.status));
      return;
    }
    const data = await response.json();
    if (data.kind === "follow") {
      document.querySelectorAll(`[data-follow-user="${data.user_id}"]`).forEach((followForm) => {
        followForm.action = data.action;
        const button = followForm.querySelector("button");
        if (button) {
          const label = data.following ? "Following" : (data.requested ? "Requested" : "Follow");
          const aria = data.following ? "Unfollow this account" : (data.requested ? "Cancel follow request" : "Follow this account");
          button.classList.toggle("active", data.following);
          button.textContent = label;
          button.setAttribute("aria-pressed", data.following ? "true" : "false");
          button.setAttribute("aria-label", aria);
          button.setAttribute("title", aria);
        }
      });
      document.querySelectorAll(`[data-profile-followers="${data.user_id}"]`).forEach((node) => {
        node.textContent = `${data.followers} ${data.followers === 1 ? "follower" : "followers"}`;
      });
      document.querySelectorAll(`[data-profile-following="${data.user_id}"]`).forEach((node) => {
        node.textContent = `${data.following_count} following`;
      });
    } else if (data.kind === "post-action") {
      if (!data.bookmarked && submitter?.dataset.actionKind === "bookmark") {
        removeUnsavedBookmark(form);
      }
      document.querySelectorAll(`[data-post-id="${data.post_id}"]`).forEach((post) => {
        const likes = post.querySelector('[data-count="likes"]');
        const reposts = post.querySelector('[data-count="reposts"]');
        if (likes) {
          likes.textContent = `${data.likes} ${data.likes === 1 ? "like" : "likes"}`;
        }
        if (reposts) {
          reposts.textContent = `${data.reposts} ${data.reposts === 1 ? "repost" : "reposts"}`;
        }
        const liked = post.querySelector('[data-action-kind="like"]');
        const bookmarked = post.querySelector('[data-action-kind="bookmark"]');
        const reposted = post.querySelector('[data-action-kind="repost"]');
        if (liked) {
          setButtonState(liked, data.liked, data.liked ? "Unlike" : "Like");
        }
        if (bookmarked) {
          setButtonState(bookmarked, data.bookmarked, data.bookmarked ? "Unbookmark" : "Bookmark");
        }
        if (reposted) {
          setButtonState(reposted, data.reposted, data.reposted ? "Unrepost" : "Repost");
        }
      });
    } else if (data.kind === "post-created") {
      showPublishedPost(form, data);
    } else if (data.kind === "draft-saved") {
      window.location.assign(data.redirect);
    }
  } catch (_err) {
    // Do not silently re-POST: the first request may have been committed even
    // though the response was lost.
    showFormError(
      form,
      "Network problem. Reload the page to check whether your submission was saved before trying again."
    );
  } finally {
    delete form.dataset.submitting;
    form.removeAttribute("aria-busy");
    submitter?.removeAttribute("aria-disabled");
  }
});

document.addEventListener("submit", (event) => {
  const form = event.target.closest("form");
  if (!form || form.dataset.enhance) {
    return;
  }
  if ((form.method || "GET").toUpperCase() !== "POST") {
    return;
  }
  if (form.dataset.submitting === "true") {
    event.preventDefault();
    return;
  }
  form.dataset.submitting = "true";
  const submitter = event.submitter || form.querySelector("button[type=submit]");
  if (submitter) {
    // A disabled named button is omitted by native form serialization.
    if (submitter.name) {
      const value = document.createElement("input");
      value.type = "hidden";
      value.name = submitter.name;
      value.value = submitter.value;
      value.dataset.submitterValue = "";
      form.append(value);
    }
    submitter.disabled = true;
  }
});

async function copyTextToClipboard(text) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch (_err) {
      // Fall back to the selection-based path below for browsers that expose
      // the Clipboard API but deny writes in this context.
    }
  }
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.top = "-1000px";
  document.body.append(textarea);
  textarea.select();
  const copied = document.execCommand("copy");
  textarea.remove();
  if (!copied) {
    throw new Error("copy command failed");
  }
}

function setCopyButtonLabel(button, label) {
  const feedback = button.querySelector("[data-copy-feedback]");
  if (feedback) {
    feedback.textContent = label;
    return;
  }
  button.textContent = label;
}

document.addEventListener("click", async (event) => {
  const button = event.target.closest("[data-copy-text]");
  if (!button) {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  const original = button.getAttribute("data-copy-label") || button.textContent || "Copy";
  if (button.dataset.copyTimer) {
    window.clearTimeout(Number.parseInt(button.dataset.copyTimer, 10));
    delete button.dataset.copyTimer;
  }
  try {
    await copyTextToClipboard(button.getAttribute("data-copy-text") || "");
    setCopyButtonLabel(button, button.getAttribute("data-copied-label") || "Copied");
  } catch (_err) {
    setCopyButtonLabel(button, button.getAttribute("data-copy-failed-label") || "Failed");
  }
  button.dataset.copyTimer = String(window.setTimeout(() => {
    setCopyButtonLabel(button, original);
    delete button.dataset.copyTimer;
  }, 1600));
});

// This optional reminder is a local preference; descriptions themselves are saved on the server.
document.querySelectorAll("[data-alt-reminder]").forEach(input => {
  try { input.checked = localStorage.getItem("rustpost-alt-reminder") === "1"; } catch (_) {}
  input.addEventListener("change", () => {
    try { localStorage.setItem("rustpost-alt-reminder", input.checked ? "1" : "0"); } catch (_) {}
  });
});
document.addEventListener("submit", event => {
  const form = event.target;
  if (!(form instanceof HTMLFormElement) || event.submitter?.value === "draft") return;
  const reminder = form.querySelector("[data-alt-reminder]");
  const input = form.querySelector("[data-composer-media]");
  if (!reminder?.checked || !input?.files) return;
  const missingNew = Array.from(input.files).some((file, index) => file.type.startsWith("image/") && mayBeImage(file) && !form.elements.namedItem(`alt_${index}`)?.value.trim());
  const missingExisting = Array.from(form.querySelectorAll("[data-retained-image]")).some(field => field.querySelector('[name="retain_media"]')?.checked && !field.querySelector("textarea")?.value.trim());
  if ((missingNew || missingExisting) && !window.confirm("An image has no description. Post or schedule it anyway?")) {
    event.preventDefault();
    event.stopImmediatePropagation();
  }
}, true);
