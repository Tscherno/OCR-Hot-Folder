// The web page: overview, task editor, history and settings. Plain JavaScript, no build step.
// Every visible text is passed to t() in English; the German ones are in lang.js.
"use strict";

// ---------------------------------------------------------------- helpers

const initial = JSON.parse(document.getElementById("initial").textContent);
const lang = document.documentElement.lang;
const locale = navigator.language.startsWith(lang) ? navigator.language : lang === "en" ? "en-GB" : lang;
const $ = (query, root = document) => root.querySelector(query);
const $$ = (query, root = document) => [...root.querySelectorAll(query)];

const t = (text, values = {}) =>
  ((lang === "de" && GERMAN[text]) || text).replace(/\{(\w+)\}/g, (all, key) => (key in values ? values[key] : all));
const one = (n, single, many) => (n === 1 ? single : many);

// html`…` escapes everything put into it, except other html`…` pieces.
class Html {
  constructor(text) { this.text = text; }
}
const escape = text => String(text).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const put = value =>
  value instanceof Html ? value.text : Array.isArray(value) ? value.map(put).join("") : value == null || value === false ? "" : escape(value);
const html = (parts, ...values) => new Html(parts.reduce((all, part, i) => all + put(values[i - 1]) + part));

// Change the page only where something is different. What is folded open and the focus stay.
function paint(el, content) {
  const text = put(content);
  if (el.painted === text) return false;
  const folds = $$("details[id]", el).map(d => [d.id, d.open]);
  const focus = el.contains(document.activeElement) ? document.activeElement.id : "";
  el.innerHTML = el.painted = text;
  for (const [id, open] of folds) document.getElementById(id)?.toggleAttribute("open", open);
  if (focus) document.getElementById(focus)?.focus({ preventScroll: true });
  return true;
}

const at = (object, path) => path.split(".").reduce((o, key) => o?.[key], object);
function setAt(object, path, value) {
  const keys = path.split("."), last = keys.pop();
  keys.reduce((o, key) => o[key], object)[last] = value;
}

// All times are those of the clock of the service, which also starts the tasks.
const serverTime = text => new Date(text.replace(" ", "T"));
const otherClock = () => Math.abs(serverTime(state.now) - Date.now()) > 5 * 60000;
const midnight = date => new Date(date).setHours(0, 0, 0, 0);
function moment(date) {
  const now = serverTime(state.now), days = Math.round((midnight(date) - midnight(now)) / 864e5);
  const time = date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });
  const year = date.getFullYear() === now.getFullYear() ? undefined : "numeric";
  const day = days === 0 ? t("today") : days === 1 ? t("tomorrow") : days === -1 ? t("yesterday")
    : date.toLocaleDateString(locale, { weekday: "short", day: "numeric", month: "short", year });
  return `${day}, ${time}`;
}
function duration(seconds) {
  const s = Math.round(seconds), two = n => String(n).padStart(2, "0");
  if (s < 60) return `${s} s`;
  return s < 3600 ? `${Math.floor(s / 60)}:${two(s % 60)} min` : `${Math.floor(s / 3600)}:${two(Math.floor((s % 3600) / 60))} h`;
}
const number = (n, digits = 0) => n.toLocaleString(locale, { maximumFractionDigits: digits });
const size = bytes => (bytes < 1048576 ? `${number(Math.ceil(bytes / 1024))} KB` : `${number(bytes / 1048576, 1)} MB`);
const languageNames = new Intl.DisplayNames([lang], { type: "language" });
function languageName(code) {
  try {
    return languageNames.of(code);
  } catch {
    return code;
  }
}
const files = n => one(n, t("1 file"), t("{n} files", { n: number(n) }));
const pages = n => one(n, t("1 page"), t("{n} pages", { n: number(n) }));

// ---------------------------------------------------------------- talking to the service

class Refused extends Error {
  constructor(problems) {
    super(problems.map(p => p.text).join(" "));
    this.problems = problems;
  }
}

async function call(method, url, body) {
  for (;;) {
    const raw = body instanceof Blob;
    let answer;
    try {
      answer = await fetch(url, {
        method,
        headers: body && !raw ? { "Content-Type": "application/json" } : {},
        body: body && !raw ? JSON.stringify(body) : body,
      });
    } catch {
      throw new Refused([{ field: "", text: t("The service cannot be reached.") }]);
    }
    const json = answer.headers.get("content-type")?.includes("json");
    if (answer.status === 401 && initial.login) {
      await askPassword();
      continue;
    }
    const data = json ? await answer.json() : await answer.text();
    if (!answer.ok) throw new Refused(data.problems || [{ field: "", text: data || answer.statusText }]);
    return data;
  }
}

function toast(text, level = "ok") {
  const el = document.createElement("p");
  el.className = level;
  el.textContent = text;
  $("#toasts").append(el);
  setTimeout(() => el.remove(), level === "error" ? 12000 : 6000);
}

// A dialog; `answer(value)` closes it and settles the promise.
function dialog(content, ready = () => {}, kind = "") {
  return new Promise(resolve => {
    const el = document.createElement("dialog"), before = document.activeElement?.id;
    el.className = kind;
    el.innerHTML = put(content);
    document.body.append(el);
    let value;
    const answer = v => {
      value = v;
      el.close();
    };
    el.addEventListener("close", () => {
      el.remove();
      // The button that opened it may have been painted anew meanwhile.
      if (before && document.activeElement === document.body) document.getElementById(before)?.focus({ preventScroll: true });
      resolve(value);
    });
    // A click beside the dialog closes it, unless it began inside (marking text).
    const beside = event => {
      const r = el.getBoundingClientRect();
      return event.target === el && (event.clientX < r.left || event.clientX > r.right || event.clientY < r.top || event.clientY > r.bottom);
    };
    let began = false;
    el.addEventListener("mousedown", event => (began = beside(event)));
    el.addEventListener("click", event => {
      if (began && beside(event) || event.target.closest("[data-close]")) answer(undefined);
    });
    ready(el, answer);
    el.showModal();
  });
}

const ask = (question, yes, danger = false) =>
  dialog(
    html`<p>${question}</p><footer><button data-close>${t("Cancel")}</button><button id="yes" class="${danger ? "danger" : "primary"}">${yes}</button></footer>`,
    (el, answer) => $("#yes", el).addEventListener("click", () => answer(true)),
    "question",
  );

const tell = text => dialog(html`<p>${text}</p><footer><button class="primary" data-close>${t("Close")}</button></footer>`, undefined, "question");

// The login has expired: ask for the password over the page, nothing typed into it is lost.
let passwordAsked = null;
function askPassword() {
  passwordAsked ||= dialog(
    html`<form><h2>${t("Please log in again")}</h2>
      <input type="text" name="username" value="admin" autocomplete="username" hidden>
      <label for="again">${t("Password")}</label>
      <input type="password" id="again" name="password" autocomplete="current-password" required>
      <p class="problem" role="alert"></p><footer><button class="primary">${t("Log in")}</button></footer></form>`,
    (el, answer) => {
      el.addEventListener("cancel", event => event.preventDefault());
      el.addEventListener("click", event => event.stopImmediatePropagation(), true);
      $("form", el).addEventListener("submit", async event => {
        event.preventDefault();
        try {
          const r = await fetch("/api/login", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ password: $("#again", el).value }),
          });
          if (r.ok) return answer(true);
          $(".problem", el).textContent = (await r.json()).problems.map(p => p.text).join(" ");
        } catch {
          $(".problem", el).textContent = t("The service cannot be reached.");
        }
        $("#again", el).select();
      });
    },
    "question",
  ).finally(() => (passwordAsked = null));
  return passwordAsked;
}

// ---------------------------------------------------------------- frame and navigation

let state = initial.state;
let settings = initial.settings;
let lastNotice = Math.max(0, ...state.notices.map(n => n.id));
const main = $("#main");
let view = null;
let shown = null;

function frame() {
  const place = location.hash.split("/")[1] || "";
  const link = (hash, text) => html`<a href="#/${hash}" ${new Html((place === hash || (!hash && ["new", "task"].includes(place))) ? 'aria-current="page"' : "")}>${text}</a>`;
  const language = (code, name) => html`<button data-do="language" data-code="${code}" lang="${code}" title="${name}" aria-pressed="${String(lang === code)}">${code.toUpperCase()}</button>`;
  paint($("#top"), html`
    <a class="brand" href="#/"><img src="/icon.png" alt="" width="28" height="28">OCR Hot Folder</a>
    <nav>${link("", t("Tasks"))}${link("history", t("History"))}${link("settings", t("Settings"))}</nav>
    <div class="language">${language("de", "Deutsch")}${language("en", "English")}</div>
    ${initial.login && html`<button class="quiet" data-do="logout">${t("Log out")}</button>`}`);
}

function banners() {
  paint($("#banners"), html`
    ${state.paused && html`<div class="banner mark" role="alert"><p>${state.paused}</p><button class="primary" data-do="resume">${t("Continue processing")}</button></div>`}
    ${state.warnings.map(text => html`<div class="banner" role="alert"><p>${text}</p></div>`)}`);
}

async function navigate() {
  if (location.hash === shown) return;
  if (view?.unsaved?.() && !(await ask(t("Your changes are not saved yet."), t("Discard changes"), true))) {
    history.replaceState(null, "", shown || "#/");
    return;
  }
  view?.leave?.();
  shown = location.hash;
  const [, place = "", id] = shown.split("/");
  view = { "": overview, new: editor, task: editor, history: past, settings: preferences }[place] || overview;
  main.replaceChildren();
  main.painted = null;
  frame();
  await run(() => view.show(id && decodeURIComponent(id)));
  main.focus({ preventScroll: true });
  scrollTo(0, 0);
}

async function refresh() {
  state = await call("GET", "/api/state");
  for (const n of state.notices.filter(n => n.id > lastNotice)) toast(`${n.task}: ${n.text}`, n.level);
  lastNotice = Math.max(0, ...state.notices.map(n => n.id));
  banners();
  view?.update?.();
}

// Ask often only while something is going on.
async function watch() {
  let failed = false;
  if (!document.hidden) {
    try {
      await refresh();
      $("#offline")?.remove();
    } catch (error) {
      failed = true;
      if (!$("#offline")) $("#top").insertAdjacentHTML("afterend", put(html`<p id="offline" class="banner" role="alert">${error.message}</p>`));
    }
  }
  const busy = state.tasks.some(v => v.running || v.queued || v.pending) || jobs.some(j => j.status === "running");
  setTimeout(watch, failed ? 5000 : busy ? 1000 : 3000);
}

async function run(work) {
  try {
    return await work();
  } catch (error) {
    toast(error.message, "error");
    if (!(error instanceof Refused)) console.error(error);
  }
}

let leaving = false;
const actions = {
  async language(el) {
    if (el.dataset.code === lang) return;
    if (view?.unsaved?.() && !(await ask(t("Your changes are not saved yet."), t("Discard changes"), true))) return;
    await call("PUT", "/api/language", { language: el.dataset.code });
    leaving = true;
    location.reload();
  },
  async logout() {
    await call("POST", "/api/logout");
    location.href = "/login";
  },
  async resume() {
    await call("POST", "/api/resume");
    await refresh();
  },
};

document.addEventListener("click", event => {
  for (const menu of $$("details.menu[open]")) {
    const chosen = event.target.closest(".menu div");
    if (menu.contains(event.target) && !chosen) continue;
    menu.open = false;
    if (chosen) $("summary", menu).focus();
  }
  const el = event.target.closest("button[data-do]");
  if (!el || el.ariaDisabled === "true" || !actions[el.dataset.do]) return;
  // Not `disabled`: the button would lose the focus.
  el.ariaDisabled = "true";
  run(() => actions[el.dataset.do](el)).finally(() => (el.ariaDisabled = null));
});
addEventListener("hashchange", navigate);
addEventListener("beforeunload", event => {
  if (!leaving && view?.unsaved?.()) event.preventDefault();
});

// ---------------------------------------------------------------- overview

const describeStart = s => {
  if (s.when === "arrival") return t("As soon as a file arrives");
  if (s.when === "monthly") return t("Every month on day {day} at {time}", { day: s.monthDay, time: s.time });
  const all = s.days.every(Boolean);
  const names = weekdays("short").filter((_, i) => s.days[i]).join(", ");
  return all ? t("Every day at {time}", { time: s.time }) : t("{days} at {time}", { days: names, time: s.time });
};
const weekdays = style => [1, 2, 3, 4, 5, 6, 7].map(day => new Date(2024, 0, day).toLocaleDateString(locale, { weekday: style }));
const pageImages = {
  clean: { title: t("Clean up"), text: t("Straightened, on white paper, without scanning marks.") },
  straight: { title: t("Only straighten"), text: t("Turned upright and straightened, otherwise unchanged.") },
  original: { title: t("Leave as scanned"), text: t("The picture stays as it is. Crooked pages are read less reliably.") },
};
const formats = { pdf: "PDF", docx: "Word", txt: "Text", html: "HTML" };

function taskCard(v) {
  const { task } = v, { input, processing, outputs } = task;
  const level = v.trouble ? "trouble" : v.running ? "running" : task.enabled ? "on" : "off";
  const status = v.running ? "" : v.queued ? t("Waiting for its turn")
    : v.trouble ? v.trouble
    : v.pending > v.again ? one(v.pending - v.again, t("1 file is still arriving"), t("{n} files are still arriving", { n: v.pending - v.again }))
    : v.again ? one(v.again, t("1 file failed and is tried again shortly"), t("{n} files failed and are tried again shortly", { n: v.again }))
    : !task.enabled ? t("Switched off")
    : v.nextRun ? t("Next start: {when}", { when: moment(serverTime(v.nextRun)) })
    : task.start.when === "arrival" ? t("Waiting for new files") : "";
  const last = v.last && html`<p class="last ${v.last.result}">${t("Last run")}: ${v.last.start && moment(serverTime(v.last.start))}.
    ${v.last.text}${v.last.files > 0 && `, ${files(v.last.files)}, ${pages(v.last.pages)}`}.
    <button class="link" id="log-${task.id}" data-do="logs" data-id="${task.id}">${t("Show log")}</button></p>`;
  return html`<article class="task ${level}" aria-label="${task.name}">
    <header>
      <h3><button role="switch" id="switch-${task.id}" aria-checked="${String(task.enabled)}" data-do="toggle" data-id="${task.id}"
        title="${task.enabled ? t("Switch off") : t("Switch on")}"><span class="visually-hidden">${t("Start by itself")}</span></button>${task.name}</h3>
      <p class="status">${status}</p>
      <span class="does">${v.running || v.queued
        ? html`<button id="go-${task.id}" data-do="stop" data-id="${task.id}">${t("Stop")}</button>`
        : html`<button id="go-${task.id}" data-do="start" data-id="${task.id}" title="${t("Process the files in the folder once, now")}">${t("Run now")}</button>`}
      <a class="button" href="#/task/${task.id}">${t("Edit")}</a>
      <details class="menu" id="menu-${task.id}"><summary id="more-${task.id}" aria-label="${t("More")}" title="${t("More")}">⋯</summary><div>
        <button data-do="logs" data-id="${task.id}">${t("Logs")}</button>
        <button data-do="copy" data-id="${task.id}">${t("Copy")}</button>
        <a href="/api/tasks/${task.id}/export" download>${t("Save as file")}</a>
        <button data-do="remove" data-id="${task.id}" class="danger">${t("Delete")}</button></div></details></span>
    </header>
    ${v.running && html`<div class="progress" data-progress="${task.id}"><i></i><p></p></div>`}
    <a class="path" href="#/task/${task.id}">
      <span><b>${t("Input")}</b><code>${input.folder}</code>${describeStart(task.start)}</span>
      <span><b>${t("Processing")}</b>${processing.languages.map(l => languageName(l)).join(", ")}
        <br>${pageImages[processing.page].title}, ${processing.accuracy === "fast" ? t("fast") : t("accurate")}</span>
      <span><b>${t("Output")}</b>${outputs.map(o => html`<span>${formats[o.format]} <code>${o.folder}</code></span>`)}</span>
    </a>
    ${last}
  </article>`;
}

let jobs = [];
let recentFor = "";

const overview = {
  async show() {
    paint(main, html`<div class="overview">
      <section id="held"></section>
      <section><div class="title"><h1>${t("Tasks")}</h1>
        <label class="button">${t("Open task file")}<input type="file" id="import" accept=".json" class="visually-hidden"></label>
        <a class="button primary" href="#/new">${t("New task")}</a></div>
        <div id="tasks"></div></section>
      <aside><section id="single"></section><section id="recent"></section></aside></div>`);
    $("#import").addEventListener("change", event => run(() => importTask(event.target)));
    recentFor = "";
    jobs = await call("GET", "/api/jobs");
    if (view === this) this.update();
  },

  update() {
    paint($("#held"), state.held.length > 0 && html`<div class="held"><h2>${one(state.held.length, t("1 document needs your decision"), t("{n} documents need your decision", { n: state.held.length }))}</h2>
      <ul>${state.held.map((h, i) => html`<li><div><b title="${h.path}">${h.name}</b> <span>${h.task}</span><p>${h.reason}</p></div>
        ${h.uncertain && html`<button data-do="release" data-index="${i}" data-accept="1" id="accept-${i}">${t("Save anyway")}</button>`}
        <button data-do="release" data-index="${i}" id="release-${i}">${t("Process again")}</button></li>`)}</ul></div>`);
    paint($("#tasks"), state.tasks.length ? state.tasks.map(taskCard)
      : html`<p class="empty">${t("There is no task yet. A task watches a folder and saves every scan in it as a searchable document.")}</p>`);
    for (const v of state.tasks.filter(v => v.running)) {
      const el = $(`[data-progress="${CSS.escape(v.task.id)}"]`);
      $("i", el).style.width = `${v.percent}%`;
      $("p", el).textContent = [v.stage, v.percent && `${Math.floor(v.percent)} %`, v.left != null && t("about {time} left", { time: duration(v.left) })].filter(Boolean).join(", ");
    }
    this.single();
    // New results: the last run of some task, or a finished single file.
    const now = JSON.stringify([state.tasks.map(v => v.last?.start), state.tasks.map(v => v.running && v.stage.match(/\d+/)?.[0]), jobs.map(j => j.status)]);
    if (now !== recentFor) {
      recentFor = now;
      run(async () => {
        const recent = await call("GET", "/api/history");
        // A document that was tried several times is listed once.
        const rows = recent.rows.filter((r, i, all) => all.findIndex(o => o.file === r.file && o.task === r.task) === i);
        if (view === overview) paint($("#recent"), rows.length > 0 && html`<h2>${t("Recently processed")}</h2>
          <ul class="recent">${rows.slice(0, 8).map(r => html`<li class="${r.status}"><b>${r.file}</b>
            <span>${outcome(r) || pages(r.pages)}, ${moment(serverTime(r.time))}</span></li>`)}</ul>
          <a href="#/history">${t("All in the history")}</a>`);
      });
    }
    if (jobs.some(j => j.status === "running")) run(async () => {
      jobs = await call("GET", "/api/jobs");
      if (view === overview) this.single();
    });
  },

  single() {
    const task = $("#single-task")?.value || "", keep = $("#single-keep")?.checked;
    paint($("#single"), html`<h2>${t("Process a single file")}</h2>
      <label class="drop" id="drop"><input type="file" id="single-file" accept=".pdf,.tif,.tiff,.jpg,.jpeg,.png,.bmp,.gif" multiple class="visually-hidden">
        <b>${t("Choose a file")}</b> ${t("or drop it here")}</label>
      <label for="single-task">${t("With the settings of")}</label>
      <select id="single-task"><option value="">${t("Standard settings")}</option>${state.tasks.map(v => html`<option value="${v.task.id}">${v.task.name}</option>`)}</select>
      <label class="check" id="single-keep-row" hidden><input type="checkbox" id="single-keep">${t("Save in the output folders of this task")}</label>
      <ul class="jobs">${jobs.slice(0, 6).map(j => html`<li class="${j.status}"><b>${j.file}</b>
        ${j.status === "running" && html`<div class="progress" data-job="${j.id}"><i></i><p></p></div>`}
        ${j.status === "done" && html`<span>${pages(j.pages)}, ${duration(j.seconds)}${j.kept && `, ${t("saved in the output folder")}`}</span>`}
        ${j.uncertain != null && html`<p class="problem">${t("Read with only {n} % certainty. Please check the result.", { n: number(j.uncertain, 1) })}</p>`}
        ${j.outputs.map((name, i) => html`<a href="/api/jobs/${j.id}/files/${i}" download>${name}</a>`)}
        ${j.status === "error" && html`<p class="problem">${j.log.filter(l => /^(Error|Fehler|Warning|Warnung)/.test(l)).join(" ") || j.log.at(-1)}</p>`}</li>`)}</ul>`);
    if (state.tasks.some(v => v.task.id === task)) $("#single-task").value = task;
    $("#single-keep").checked = Boolean(keep);
    $("#single-keep-row").hidden = !$("#single-task").value;
    for (const j of jobs.filter(j => j.status === "running")) {
      const el = $(`[data-job="${j.id}"]`);
      if (!el) continue;
      $("i", el).style.width = `${j.percent}%`;
      $("p", el).textContent = [j.stage, j.percent && `${Math.floor(j.percent)} %`].filter(Boolean).join(", ");
    }
  },
};

async function importTask(input) {
  const [file] = input.files;
  input.value = "";
  let content;
  try {
    content = JSON.parse(await file.text());
  } catch {
    return toast(t("This is not a task file."), "error");
  }
  const { task, note } = await call("POST", "/api/tasks/import", content);
  await refresh();
  if (note) await tell(note);
  else toast(t("“{name}” was added and is switched off.", { name: task.name }));
}

async function sendFiles(list) {
  const task = $("#single-task")?.value || "", keep = task && $("#single-keep")?.checked;
  for (const file of list) {
    if (file.size > initial.maxUpload) {
      toast(t("“{name}” is too large.", { name: file.name }), "error");
      continue;
    }
    toast(t("“{name}” is being sent.", { name: file.name }), "info");
    const query = new URLSearchParams({ name: file.name, task, keep: keep ? "1" : "" });
    await run(() => call("POST", `/api/process?${query}`, file));
  }
  jobs = await call("GET", "/api/jobs");
  if (view === overview) overview.update();
}

document.addEventListener("change", event => {
  if (event.target.id === "single-file") {
    const list = [...event.target.files];
    event.target.value = "";
    run(() => sendFiles(list));
  }
  if (event.target.id === "single-task") $("#single-keep-row").hidden = !event.target.value;
});
// Files can be dropped anywhere: on the overview they are processed, in the editor tried out.
for (const type of ["dragover", "dragleave", "drop"]) {
  document.addEventListener(type, event => {
    if (![...(event.dataTransfer?.types || [])].includes("Files")) return;
    event.preventDefault();
    document.body.classList.toggle("dropping", type === "dragover");
    if (type !== "drop" || $("dialog")) return;
    const list = [...event.dataTransfer.files];
    if (view === overview) run(() => sendFiles(list));
    if (view === editor) trial.open(list[0]);
  });
}

const act = (verb, message) => async el => {
  await call("POST", `/api/tasks/${el.dataset.id}/${verb}`);
  if (message) toast(message);
  await refresh();
};
Object.assign(actions, {
  start: act("run"),
  copy: act("copy", t("The copy is switched off.")),
  async stop(el) {
    const { switchedOff } = await call("POST", `/api/tasks/${el.dataset.id}/stop`);
    if (switchedOff) toast(t("The task was stopped and switched off, otherwise it would start again at once."), "info");
    await refresh();
  },
  async toggle(el) {
    const on = el.getAttribute("aria-checked") !== "true";
    try {
      await call("POST", `/api/tasks/${el.dataset.id}/${on ? "on" : "off"}`);
    } catch (error) {
      // What is missing is shown where it can be corrected.
      if (on && error.problems?.some(p => p.field)) {
        editor.showProblems = true;
        location.hash = `#/task/${el.dataset.id}`;
      }
      throw error;
    }
    await refresh();
  },
  async remove(el) {
    const { name } = state.tasks.find(v => v.task.id === el.dataset.id).task;
    if (!(await ask(t("Delete the task “{name}”? Your documents are not touched.", { name }), t("Delete"), true))) return;
    await call("DELETE", `/api/tasks/${el.dataset.id}`);
    await refresh();
    main.focus();
  },
  async release(el) {
    const { id, key } = state.held[el.dataset.index];
    await call("POST", "/api/held/release", { id, key, accept: Boolean(el.dataset.accept) });
    const v = state.tasks.find(v => v.task.id === id);
    if (!(v.task.enabled && v.task.start.when === "arrival")) await call("POST", `/api/tasks/${id}/run`);
    await refresh();
  },
  async logs(el) {
    const { id } = el.dataset, names = await call("GET", `/api/tasks/${id}/logs`);
    const { name } = state.tasks.find(v => v.task.id === id).task;
    if (!names.length) return toast(t("This task has not run yet."), "info");
    // "20261222-140211.log"
    const label = n => moment(serverTime(n.replace(/^(\d{4})(\d\d)(\d\d)-(\d\d)(\d\d)(\d\d).*/, "$1-$2-$3 $4:$5:$6")));
    await dialog(
      html`<header><h2>${t("Log of “{name}”", { name })}</h2><button data-close>${t("Close")}</button></header>
        <label for="log-choice">${t("Run")}</label><select id="log-choice">${names.map(n => html`<option value="${n}">${label(n)}</option>`)}</select><pre tabindex="0"></pre>`,
      el => {
        const load = () => run(async () => ($("pre", el).textContent = await call("GET", `/api/tasks/${id}/logs/${encodeURIComponent($("select", el).value)}`)));
        $("select", el).addEventListener("change", load);
        load();
      },
      "wide",
    );
  },
});

// ---------------------------------------------------------------- task editor

const MASK = "•".repeat(8);
const tokens = {
  name: t("File name"), date: t("Date"), time: t("Time"), number: t("Running number"),
  year: t("Year"), month: t("Month"), day: t("Day"), ext: t("Original type"),
};
function exampleName(pattern) {
  const now = serverTime(state.now), two = n => String(n).padStart(2, "0");
  const [year, month, day] = [now.getFullYear(), two(now.getMonth() + 1), two(now.getDate())];
  const values = { name: "Scan 0815", date: `${year}-${month}-${day}`, time: `${two(now.getHours())}-${two(now.getMinutes())}-00`, number: "0001", year, month, day, ext: "pdf" };
  return (pattern.trim() || "{name}").replace(/\{(\w+)\}/g, (all, key) => values[key] ?? all);
}

// Form fields. Values are filled in afterwards (editor.fill), so the page is only rebuilt
// when its structure changes, never while somebody is typing.
const problem = key => html`<p class="problem" data-problem="${key}" id="${key}-problem"></p>`;
const hint = text => text && html`<small>${text}</small>`;
const field = (key, label, input, help) => html`<div class="field"><label for="${key}">${label}</label>${input}${hint(help)}${problem(key)}</div>`;
const textInput = (key, extra = "") => html`<input type="text" id="${key}" data-key="${key}" spellcheck="false" autocomplete="off" ${new Html(extra)}>`;
const numberInput = (key, min, max) => html`<input type="number" id="${key}" data-key="${key}" min="${min}" max="${max}">`;
const folder = (key, label, help) =>
  field(key, label, html`<span class="joined">${textInput(key)}<button type="button" data-do="browse" data-for="${key}">${t("Choose")}</button></span>`, help);
// Whole numbers within the limits of the field, whatever has been typed.
const amountOf = el => Math.min(Math.max(Math.round(Number(el.value)) || 0, el.min), el.max);
const check = (key, label, help) => html`<label class="check"><input type="checkbox" id="${key}" data-key="${key}"><span>${label}${hint(help)}</span></label>`;
const choice = (key, label, options) => html`<fieldset class="choice"><legend>${label}</legend>${Object.entries(options).map(([value, { title, text }]) => html`
  <label><input type="radio" id="${key}-${value}" name="${key}" value="${value}" data-key="${key}"><span><b>${title}</b>${hint(text)}</span></label>`)}</fieldset>`;
// Rarely needed settings are folded away, unless one of them is in use when the task is
// opened (see editor.render).
const more = (id, inUse, title, content) => {
  editor.folds.set(id, Boolean(inUse));
  return html`<details id="${id}"><summary>${title}</summary>${content}</details>`;
};
const section = (title, about, content) => html`<section class="sheet"><div><h2>${title}</h2><p>${about}</p></div><div>${content}</div></section>`;

const special = p => {
  const usual = initial.newTask.processing;
  return ["folds", "holes", "dust", "flatten", "splitSpreads", "barcodes", "redoPdfText", "holdBelow", "corrections"].some(key => p[key] !== usual[key]);
};

const editor = {
  async show(id) {
    const found = id && state.tasks.find(v => v.task.id === id);
    if (id && !found) {
      toast(t("This task no longer exists."), "error");
      location.hash = "#/";
      return;
    }
    this.draft = structuredClone(found ? found.task : initial.newTask);
    this.saved = this.stored = JSON.stringify(this.draft);
    this.folds = new Map();
    this.unfolded = new Set();
    this.problems = [];
    this.touched = new Set();
    paint(main, html`<div class="editor"><form id="form" novalidate></form><aside id="trial"></aside></div>`);
    const form = $("#form");
    form.addEventListener("submit", event => event.preventDefault());
    form.addEventListener("input", event => this.edit(event));
    form.addEventListener("change", () => this.render());
    // A stored password is shown as dots: the first key replaces all of them.
    form.addEventListener("beforeinput", event => {
      if (event.target.type !== "password" || event.target.value !== MASK) return;
      event.target.value = "";
      event.target.dispatchEvent(new Event("input", { bubbles: true }));
    });
    this.render();
    trial.show();
    this.check();
  },

  unsaved() {
    return JSON.stringify(this.draft) !== this.saved;
  },

  // Every few seconds: is the task running, or was it changed on another device?
  update() {
    const { id } = this.draft, el = $("#meanwhile");
    if (!id || !el) return;
    const v = state.tasks.find(v => v.task.id === id);
    paint(el, !v ? html`<p>${t("This task was deleted meanwhile.")}</p>`
      : v.running || v.queued ? html`<p>${t("The task is running. You can save when it has finished.")}</p><button type="button" id="stop-here" data-do="stopHere">${t("Stop")}</button>`
      : JSON.stringify(v.task) !== this.stored && html`<p>${t("The task was changed elsewhere meanwhile. Saving replaces those changes.")}</p>`);
  },

  leave() {
    this.showProblems = false;
    this.saved = JSON.stringify(this.draft);
    clearTimeout(this.timer);
    trial.close();
  },

  edit({ target: el }) {
    const { key, day } = el.dataset;
    if (day !== undefined) this.draft.start.days[day] = el.checked;
    else if (!key) return;
    else setAt(this.draft, key, el.type === "checkbox" ? el.checked : el.type === "number" ? amountOf(el) : el.value);
    this.touched.add(day !== undefined ? "start.days" : key);
    this.changed();
  },

  changed() {
    for (const el of $$("[data-example]")) {
      const o = this.draft.outputs[el.dataset.example];
      el.textContent = `${exampleName(o.name)}.${o.format}`;
    }
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.check(), 500);
    trial.refresh();
  },

  // Ask the service what is wrong and when the task would start.
  async check() {
    const draft = JSON.stringify(this.draft);
    try {
      const { next, problems } = await call("POST", "/api/check", this.draft);
      if (view !== this || draft !== JSON.stringify(this.draft)) return;
      this.problems = problems;
      const el = $("#next");
      if (el) el.textContent = next.length ? t("Next: {list}", { list: next.map(n => moment(serverTime(n))).join("; ") }) : "";
      this.fill();
    } catch {
      // Saving will tell.
    }
  },

  render() {
    const { draft } = this, { input, start, processing } = draft;
    this.folds.clear();
    paint($("#form"), html`
      <div class="title"><h1>${draft.id ? t("Edit task") : t("New task")}</h1></div>
      <section class="sheet"><div><h2>${t("Name")}</h2><p>${t("Shown in the overview and in the history.")}</p></div>
        <div class="field"><label class="visually-hidden" for="name">${t("Name")}</label>${textInput("name", 'maxlength="80"')}${problem("name")}</div></section>

      ${section(t("Input"), t("Where the scans arrive and where they go afterwards."), html`
        ${folder("input.folder", t("Watched folder"), t("PDF, TIFF, JPEG, PNG, BMP and GIF files in it are processed."))}
        ${choice("input.originals", t("What happens to the scans afterwards?"), {
          move: { title: t("Move them to another folder"), text: t("The watched folder stays empty and the originals are kept.") },
          keep: { title: t("Leave them where they are"), text: t("The service remembers which files it has processed.") },
          delete: { title: t("Delete them"), text: t("They cannot be restored.") },
        })}
        ${input.originals === "move" && folder("input.doneFolder", t("Folder for processed scans"))}
        ${more("more-input", input.subfolders || input.combine !== "file", t("Subfolders, single pages, failed scans"), html`
          ${check("input.subfolders", t("Also look into subfolders"), t("The output folder gets the same subfolders."))}
          ${choice("input.combine", t("What is one document?"), {
            file: { title: t("Every file"), text: t("The usual case: the scanner saves one file per document.") },
            folder: { title: t("All files of a folder together"), text: t("For pages scanned one by one. They are joined in the order of their names.") },
          })}
          ${folder("input.errorFolder", t("Folder for scans that fail"), t("Leave it empty to keep them in the watched folder until you decide."))}`)}`)}

      ${section(t("Start"), t("When the service looks for new scans."), html`
        ${choice("start.when", t("When does it start?"), {
          arrival: { title: t("As soon as a file arrives"), text: t("A file is processed once it has not changed for {time}, so nothing is read while it is still being copied.", { time: duration(settings.settleSecs) }) },
          weekly: { title: t("At a fixed time"), text: t("All files that have arrived by then are processed, for example at night.") },
          monthly: { title: t("Once a month") },
        })}
        ${start.when === "weekly" && html`<div class="field"><div class="days" role="group" aria-label="${t("Days")}">${weekdays("short").map((name, i) => html`
          <label><input type="checkbox" id="day-${i}" data-day="${i}"><span>${name}</span></label>`)}</div>${problem("start.days")}</div>`}
        ${start.when !== "arrival" && html`<div class="row">${start.when === "monthly" && field("start.monthDay", t("Day of the month"), numberInput("start.monthDay", 1, 31), t("In shorter months it is the last day at the latest."))}
        ${field("start.time", t("Time"), html`<input type="time" id="start.time" data-key="start.time">`)}</div>
        ${otherClock() && hint(t("The clock of the service shows {time}. Its time zone is set with the variable TZ.", { time: moment(serverTime(state.now)) }))}
        <p id="next" class="note" aria-live="polite"></p>`}`)}

      ${section(t("Processing"), t("How the text is read and how the pages look in the PDF."), html`
        <div class="field"><label for="add-language">${t("Languages in the documents")}</label>
          <div class="chips">${processing.languages.map(code => html`<button type="button" data-do="dropLanguage" data-code="${code}" id="language-${code}" title="${t("Remove")}">${languageName(code)}</button>`)}
          <select id="add-language"><option value="">${t("Add a language")}</option>${initial.languages.filter(c => !processing.languages.includes(c))
            .map(c => [languageName(c), c]).sort((a, b) => a[0].localeCompare(b[0], locale)).map(([name, c]) => html`<option value="${c}">${name}</option>`)}</select></div>
          ${hint(t("Only choose languages that really occur. Each further one makes mix-ups a little more likely."))}${problem("processing.languages")}</div>
        ${choice("processing.accuracy", t("How is the text read?"), {
          accurate: { title: t("Accurate"), text: t("Finds small and faint text too and reads uncertain words a second time. The best choice for archives.") },
          fast: { title: t("Fast"), text: t("Several times faster. Enough for clean, printed pages.") },
        })}
        ${choice("processing.page", t("What should the pages look like?"), pageImages)}
        ${check("processing.dropBlankPages", t("Leave out blank pages"), t("For example the empty back sides of a duplex scan."))}
        ${more("more-processing", special(processing), t("Books, photos, corrections and more"), html`
          ${processing.page === "clean" && html`<fieldset class="sub"><legend>${t("Clean up removes")}</legend>
            ${check("processing.folds", t("Fold lines"))}${check("processing.holes", t("Punch holes and marks along the edge"))}${check("processing.dust", t("Dust and specks"))}</fieldset>`}
          ${processing.page !== "original" && check("processing.flatten", t("Flatten photographed pages"), t("For photos of paper and curved book pages. Flat scans stay as they are. Takes longer."))}
          ${check("processing.splitSpreads", t("Split double pages"), t("Two facing pages of a book become two pages."))}
          ${check("processing.barcodes", t("Put barcodes and QR codes into the text"))}
          ${check("processing.redoPdfText", t("Read PDFs again that already contain text"), t("Otherwise their own text is used, and PDFs made on a computer are saved unchanged."))}
          ${field("processing.holdBelow", t("Hold back documents read with less certainty than"), html`<span class="unit">${numberInput("processing.holdBelow", 0, 100)} %</span>`, t("They wait in the overview for your decision. 0 switches this off."))}
          ${field("processing.corrections", t("Always correct these words"), html`<textarea id="processing.corrections" data-key="processing.corrections" rows="3" placeholder="Rechnnug = Rechnung" spellcheck="false"></textarea>`, t("One per line: wrong = right"))}`)}`)}

      ${section(t("Output"), t("What is saved and where. Several formats at once are possible."), html`
        ${draft.outputs.map((o, i) => this.output(o, i))}
        <button type="button" data-do="addOutput">${t("Add another format")}</button>${problem("outputs")}`)}

      <footer class="save"><div id="meanwhile" role="status"></div><p class="problem" data-problem="" role="alert"></p>
        <a class="button" href="#/">${t("Cancel")}</a>
        ${draft.enabled ? html`<button type="button" class="primary" data-do="save">${t("Save")}</button>`
          : html`<button type="button" data-do="save">${t("Save")}</button><button type="button" class="primary" data-do="save" data-on="1">${t("Save and switch on")}</button>`}</footer>`);
    for (const [id, inUse] of this.folds) if (!this.unfolded.has(id)) document.getElementById(id).open = inUse;
    this.unfolded = new Set(this.folds.keys());
    this.fill();
    this.changed();
    this.update();
  },

  output(o, i) {
    const key = `outputs.${i}`;
    return html`<fieldset class="output"><legend class="visually-hidden">${t("Output {n}", { n: i + 1 })}</legend>
      <div class="formats">${Object.entries(formats).map(([value, name]) => html`<label><input type="radio" id="${key}.format-${value}" name="${key}.format" value="${value}" data-key="${key}.format"><span>${name}</span></label>`)}
        ${this.draft.outputs.length > 1 && html`<button type="button" class="link danger" data-do="dropOutput" data-index="${i}">${t("Remove")}</button>`}</div>
      ${folder(`${key}.folder`, t("Save in"))}
      ${field(`${key}.name`, t("File name"), textInput(`${key}.name`), html`${t("Example")}: <span data-example="${i}"></span>`)}
      <div class="tokens" role="group" aria-label="${t("Insert into the file name")}">${initial.placeholders.map(p => html`<button type="button" data-do="insert" data-for="${key}.name" data-token="{${p}}">${tokens[p]}</button>`)}</div>
      ${o.format === "pdf" ? html`
        ${choice(`${key}.pdf.size`, t("File size"), {
          small: { title: t("Small"), text: t("Sharp text over a reduced background. Good for sending.") },
          balanced: { title: t("Balanced"), text: t("Pictures like a good photocopy. Right for most documents.") },
          lossless: { title: t("Lossless"), text: t("No loss from compression, up to 300 dpi. Files get several times larger.") },
        })}
        ${check(`${key}.pdf.grayscale`, t("Shades of grey instead of colour"))}
        ${more(`more-${i}`, o.pdf.archive || o.pdf.password, t("Archive and password"), html`
          ${check(`${key}.pdf.archive`, t("Archive file (PDF/A)"), t("For long-term storage: everything needed to show it is inside the file."))}
          ${field(`${key}.pdf.password`, t("Password to open the file"), html`<input type="password" id="${key}.pdf.password" data-key="${key}.pdf.password" autocomplete="new-password">`, t("Empty: the file opens without a password."))}`)}`
      : check(`${key}.lineBreaks`, t("Keep the line breaks of the page"), t("Otherwise lines are joined into paragraphs."))}</fieldset>`;
  },

  fill() {
    for (const el of $$("#form [data-key]")) {
      const value = at(this.draft, el.dataset.key);
      if (el.type === "radio") el.checked = el.value === value;
      else if (el.type === "checkbox") el.checked = value;
      else if (el !== document.activeElement && el.value !== String(value)) el.value = value;
    }
    for (const el of $$("#form [data-day]")) el.checked = this.draft.start.days[el.dataset.day];
    const rest = new Map(this.problems.filter(p => this.showProblems || this.touched.has(p.field)).map(p => [p.field, p.text]));
    for (const el of $$("#form [data-problem]")) {
      const key = el.dataset.problem, text = rest.get(key) || "";
      if (!key) continue;
      rest.delete(key);
      el.textContent = text;
      const input = document.getElementById(key);
      input?.setAttribute("aria-invalid", Boolean(text));
      if (text) input?.setAttribute("aria-describedby", el.id);
      else input?.removeAttribute("aria-describedby");
      if (text) el.closest("details")?.setAttribute("open", "");
    }
    $('#form [data-problem=""]').textContent = [...rest.values()].join(" ");
  },
};

Object.assign(actions, {
  async save(el) {
    const task = { ...editor.draft, enabled: editor.draft.enabled || Boolean(el.dataset.on) };
    try {
      await call(task.id ? "PUT" : "POST", task.id ? `/api/tasks/${task.id}` : "/api/tasks", task);
    } catch (error) {
      if (!error.problems) throw error;
      editor.showProblems = true;
      editor.problems = error.problems;
      editor.fill();
      const first = $$("#form .problem").find(p => p.textContent), { problem } = first?.dataset || {};
      if (problem) $('#form [data-problem=""]').textContent ||= t("Please check the marked fields.");
      document.getElementById(problem)?.focus({ preventScroll: true });
      first?.scrollIntoView({ block: "center" });
      return;
    }
    editor.saved = JSON.stringify(editor.draft);
    toast(task.enabled ? t("“{name}” is saved and switched on.", { name: task.name }) : t("“{name}” is saved.", { name: task.name }));
    await refresh();
    location.hash = "#/";
  },
  async stopHere() {
    await call("POST", `/api/tasks/${editor.draft.id}/stop`);
    state = await call("GET", "/api/state");
    // Switched off by this button, not by somebody else.
    editor.stored = JSON.stringify(state.tasks.find(v => v.task.id === editor.draft.id)?.task);
    editor.update();
  },
  addOutput() {
    const { outputs } = editor.draft, last = outputs.at(-1);
    const format = Object.keys(formats).find(f => !outputs.some(o => o.format === f)) || "pdf";
    outputs.push({ ...structuredClone(initial.newTask.outputs[0]), format, folder: last.folder, name: last.name });
    editor.render();
    document.getElementById(`outputs.${outputs.length - 1}.format-${format}`).focus();
  },
  dropOutput(el) {
    editor.draft.outputs.splice(el.dataset.index, 1);
    editor.render();
  },
  dropLanguage(el) {
    editor.draft.processing.languages = editor.draft.processing.languages.filter(c => c !== el.dataset.code);
    editor.touched.add("processing.languages");
    editor.render();
  },
  insert(el) {
    const input = document.getElementById(el.dataset.for);
    input.setRangeText(el.dataset.token, input.selectionStart, input.selectionEnd, "end");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.focus();
  },
  async browse(el) {
    const input = document.getElementById(el.dataset.for);
    const chosen = await chooseFolder(input.value);
    if (!chosen) return;
    input.value = chosen;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  },
});
document.addEventListener("change", event => {
  if (event.target.id !== "add-language" || !event.target.value) return;
  editor.draft.processing.languages.push(event.target.value);
  editor.render();
});

const chooseFolder = start =>
  dialog(
    html`<header><h2>${t("Choose a folder")}</h2><button data-close>${t("Cancel")}</button></header>
      <p><code id="here"></code></p><ul id="folders" tabindex="0"></ul>
      <form class="joined"><input type="text" id="new-folder" aria-label="${t("Name of the new folder")}" placeholder="${t("Name of the new folder")}"><button>${t("Create")}</button></form>
      <p class="problem" role="alert"></p>
      <footer><button class="primary" id="take">${t("Use this folder")}</button></footer>`,
    (el, answer) => {
      let here;
      const say = text => ($(".problem", el).textContent = text);
      const join = name => here.path.replace(/[\\/]$/, "") + here.separator + name;
      const open = async path => {
        here = await call("GET", `/api/folders?path=${encodeURIComponent(path)}`);
        $("#here", el).textContent = here.path;
        say("");
        paint($("#folders", el), html`${here.parent && html`<li><button data-path="${here.parent}">${t("Up one level")}</button></li>`}
          ${here.folders.map(f => html`<li><button data-path="${join(f)}">${f}</button></li>`)}`);
      };
      const attempt = work => work().catch(error => say(error.message));
      $("#folders", el).addEventListener("click", event => {
        const { path } = event.target.dataset;
        if (path) attempt(() => open(path));
      });
      $("form", el).addEventListener("submit", event => {
        event.preventDefault();
        const name = $("#new-folder", el).value.trim();
        if (name) attempt(async () => {
          await call("POST", "/api/folders", { path: join(name) });
          $("#new-folder", el).value = "";
          await open(join(name));
        });
      });
      $("#take", el).addEventListener("click", () => answer(here?.path));
      // The folder may not exist yet: begin at the top then.
      open(start).catch(() => attempt(() => open("")));
    },
  );

// ---------------------------------------------------------------- trying out the settings

const uncertain = ([, , , , certainty, , conflict]) => certainty < 0.8 || conflict;
const picture = (data, text) => html`<img src="data:image/jpeg;base64,${data}" alt="${text}">`;

const trial = {
  file: null,
  after: true,

  show() {
    paint($("#trial"), html`<h2>${t("Try it out")}</h2>
      <p>${t("Shows the first page of a scan with these settings. Nothing is saved.")}</p>
      <label class="drop"><input type="file" id="trial-file" accept=".pdf,.tif,.tiff,.jpg,.jpeg,.png,.bmp,.gif" class="visually-hidden"><b>${t("Choose a scan")}</b> ${t("or drop it here")}</label>
      <p id="trial-status" class="note" role="status"></p><div id="trial-result"></div>`);
    $("#trial-file").addEventListener("change", event => this.open(event.target.files[0]));
  },

  close() {
    this.file = this.result = null;
    clearTimeout(this.timer);
  },

  open(file) {
    if (!file) return;
    if (file.size > initial.maxSample) return toast(t("“{name}” is too large.", { name: file.name }), "error");
    this.file = file;
    this.asked = "";
    this.refresh(0);
  },

  // The settings that change the page; the rest does not need another try.
  settings() {
    const { processing, outputs } = editor.draft;
    const pdfs = outputs.map(({ format, pdf: { size, grayscale } }) => ({ format, pdf: { size, grayscale } }));
    return JSON.stringify({ processing: { ...processing, holdBelow: 0 }, outputs: pdfs });
  },

  refresh(delay = 900) {
    if (!this.file || this.settings() === this.asked) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.run(), delay);
  },

  // One at a time: the service cannot be stopped in the middle of a page.
  async run() {
    if (this.busy || !this.file) return;
    const { file } = this;
    this.busy = true;
    this.asked = this.settings();
    $("#trial-status").textContent = t("“{name}” is being read…", { name: file.name });
    $("#trial").setAttribute("aria-busy", "true");
    try {
      const result = await call("POST", `/api/sample?name=${encodeURIComponent(file.name)}`, new Blob([this.asked, "\n", file]));
      if (this.file === file) {
        this.result = result;
        this.draw();
      }
    } catch (error) {
      if (this.file === file) $("#trial-status").textContent = error.message;
    } finally {
      this.busy = false;
      $("#trial")?.removeAttribute("aria-busy");
      if (this.file && (this.file !== file || this.settings() !== this.asked)) this.run();
    }
  },

  draw() {
    const { result: r, after } = this, weak = after ? r.boxes.filter(uncertain) : [];
    $("#trial-status").textContent = [
      r.digital && t("This PDF was made on a computer and has text of its own."),
      r.certainty != null && t("Read with {n} % certainty", { n: number(100 * r.certainty, 1) }),
      r.bytes && t("about {size} per page as PDF", { size: size(r.bytes) }),
      duration(r.ms / 1000),
    ].filter(Boolean).join(", ");
    paint($("#trial-result"), html`
      <div class="segments" role="group" aria-label="${t("Page")}"><button data-do="side" data-after="" id="before" aria-pressed="${String(!after)}">${t("Before")}</button><button data-do="side" data-after="1" id="after" aria-pressed="${String(after)}">${t("After")}</button>
        <button data-do="enlarge" class="link">${t("Enlarge")}</button></div>
      <div class="page">${after ? picture(r.after, t("Page after processing")) : picture(r.before, t("Page as scanned"))}
        ${weak.map(([x, y, w, h, c, text]) => html`<mark title="${text} (${Math.round(100 * c)} %)" style="left:${100 * x}%;top:${100 * y}%;width:${100 * w}%;height:${100 * h}%"></mark>`)}</div>
      ${weak.length > 0 && html`<p class="note">${t("Uncertain words are highlighted. Point at one to see how it was read.")}</p>`}
      <details id="trial-text" open><summary>${t("Recognised text")}</summary><pre tabindex="0">${r.text || t("No text found.")}</pre></details>
      ${r.notes.length > 0 && html`<details id="trial-notes"><summary>${t("What was done to the page")}</summary><ul>${r.notes.map(n => html`<li>${n}</li>`)}</ul></details>`}`);
  },
};
Object.assign(actions, {
  side(el) {
    trial.after = Boolean(el.dataset.after);
    trial.draw();
  },
  // Not awaited: the button stays usable.
  enlarge() {
    const { before, after } = trial.result;
    dialog(html`<header><h2>${trial.file.name}</h2><button data-close>${t("Close")}</button></header>
      <div class="sides"><figure><figcaption>${t("Before")}</figcaption>${picture(before, t("Page as scanned"))}</figure>
      <figure><figcaption>${t("After")}</figcaption>${picture(after, t("Page after processing"))}</figure></div>`, undefined, "wide");
  },
});

// ---------------------------------------------------------------- history

// What to say instead of the number of pages.
const outcome = r => r.status === "error" ? t("failed") : r.status === "review" ? t("held back") : "";

const past = {
  async show() {
    this.rows = [];
    paint(main, html`<div class="title"><h1>${t("History")}</h1></div>
      <form class="filter" id="filter"><label class="visually-hidden" for="search">${t("Search")}</label><input type="search" id="search" placeholder="${t("File or task")}">
        <label class="check"><input type="checkbox" id="failed"><span>${t("Only failed ones")}</span></label></form>
      <p id="today" class="note"></p><div id="rows"></div>`);
    $("#filter").addEventListener("submit", event => event.preventDefault());
    $("#filter").addEventListener("input", () => {
      clearTimeout(this.timer);
      this.timer = setTimeout(() => run(() => this.load()), 250);
    });
    await this.load();
  },

  async load(more = false) {
    const query = new URLSearchParams({ q: $("#search").value.trim(), errors: $("#failed").checked, offset: more ? this.rows.length : 0 });
    const { today, rows } = await call("GET", `/api/history?${query}`);
    if (view !== this) return;
    this.rows = more ? this.rows.concat(rows) : rows;
    const documents = one(today.docs, t("1 document"), t("{n} documents", { n: number(today.docs) }));
    $("#today").textContent = today.docs
      ? t("Today: {documents}, {pages}, {failed} failed", { documents, pages: pages(today.pages), failed: number(today.errors) })
      : t("Nothing has been processed today.");
    paint($("#rows"), this.rows.length ? html`<div class="table"><table><thead><tr><th>${t("Document")}</th><th>${t("Task")}</th><th>${t("When")}</th><th class="n">${t("Pages")}</th><th class="n">${t("Duration")}</th><th class="n">${t("Uncertain words")}</th></tr></thead>
      <tbody>${this.rows.map(r => html`<tr class="${r.status}"><td>${r.detail ? html`<details id="row-${r.id}"><summary>${r.file}</summary><pre>${r.detail}</pre></details>` : r.file}</td>
        <td>${r.task}</td><td>${moment(serverTime(r.time))}</td><td class="n">${outcome(r) || number(r.pages)}</td><td class="n">${duration(r.ms / 1000)}</td>
        <td class="n">${r.words > 0 && t("{part} of {all}", { part: number(r.uncertain), all: number(r.words) })}</td></tr>`)}</tbody></table></div>
      ${rows.length === 50 && html`<button data-do="older">${t("Show older ones")}</button>`}`
      : html`<p class="empty">${$("#search").value || $("#failed").checked ? t("Nothing matches.") : t("Processed documents are listed here.")}</p>`);
  },
};
actions.older = () => past.load(true);

// ---------------------------------------------------------------- settings

const preferences = {
  async show() {
    const amount = (key, label, min, max, unit, help) => field(key, label, html`<span class="unit">${numberInput(key, min, max)} ${unit}</span>`, help);
    paint(main, html`<form id="settings" novalidate><div class="title"><h1>${t("Settings")}</h1></div>
      ${section(t("Files"), t("Apply to all tasks."), html`
        ${amount("settleSecs", t("A file is complete when it has not changed for"), 1, 3600, t("seconds"), t("Choose more if your scanner pauses between pages. Files whose end is missing wait longer by themselves."))}
        ${amount("attempts", t("Give up on a document after"), 1, 100, t("attempts"))}
        ${amount("keepLogs", t("Keep the last logs of each task"), 1, 10000, "")}`)}
      ${section(t("Load"), t("How much of the computer the service may use."), html`
        ${amount("cores", t("Processor cores for reading text"), 0, 256, "", html`<span id="system">${t("0 chooses a careful number by itself.")}</span> ${t("Takes effect after the next start of the service.")}`)}
        ${amount("parallel", t("Documents at the same time"), 1, 16, "", t("One is right for most computers. Each further one needs up to 2 GB of memory."))}`)}
      ${section(t("Notification"), t("For home automation and other programs."), field("webhook", t("Address that is called after every run"), textInput("webhook", 'placeholder="https://"'), t("It receives the result as JSON. Leave it empty if you do not need it.")))}
      <footer class="save"><p class="problem" data-problem="" role="alert"></p><button type="button" class="primary" data-do="saveSettings">${t("Save")}</button></footer>
      <p class="note">OCR Hot Folder ${initial.version}</p></form>`);
    this.fill();
    $("#settings").addEventListener("submit", event => event.preventDefault());
    const system = await call("GET", "/api/system");
    if (view !== this) return;
    $("#system").textContent = t("0 chooses a careful number by itself, here {n}.", { n: system.threads });
    if (!system.models.ready) toast(t("The models for reading text are missing in {folder}.", { folder: system.models.dir }), "error");
  },

  fill() {
    for (const el of $$("#settings [data-key]")) el.value = settings[el.dataset.key];
  },

  values() {
    const values = { ...settings };
    for (const el of $$("#settings [data-key]")) values[el.dataset.key] = el.type === "number" ? amountOf(el) : el.value.trim();
    return values;
  },

  unsaved() {
    return Boolean($("#settings")) && JSON.stringify(this.values()) !== JSON.stringify(settings);
  },
};
actions.saveSettings = async () => {
  for (const el of $$("#settings .problem")) el.textContent = "";
  try {
    settings = await call("PUT", "/api/settings", preferences.values());
  } catch (error) {
    if (!error.problems) throw error;
    for (const p of error.problems) $(`#settings [data-problem="${p.field}"]`).textContent = p.text;
    return;
  }
  preferences.fill();
  toast(t("The settings are saved."));
};

// ---------------------------------------------------------------- start

banners();
navigate().then(() => setTimeout(watch, 1000));
