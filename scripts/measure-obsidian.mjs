#!/usr/bin/env node
// macOS で、Obsidian を README の「速さ」と同じ条件で測る。使い方: scripts/measure-obsidian.mjs [起動の回数] [launch|time|search|type|find]
// 2 つ目を付けると、起動と待機、入力と検索の時間、検索中のメモリと CPU、待機・入力中のメモリと CPU、
// メモの中の検索と置換のうち、1 つだけ測る。
// 設定とメモは一時フォルダに置く。ふだん使っている Obsidian には触れず、起動したままでもよい。プラグインは標準のものだけ。
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const APP = "/Applications/Obsidian.app";
const RUNS = Number(process.argv[2] ?? 10);
const only = process.argv[3];
const want = (part) => !only || only === part;
const tmp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "obsidian-")));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const median = (xs) => xs.toSorted((a, b) => a - b)[Math.floor((xs.length - 1) / 2)];
const sh = (...a) => execFileSync(a[0], a.slice(1), { encoding: "utf8", maxBuffer: 1e8 });
let app;

/** 開くメモ `t.md` と、設定だけのある保管庫。 */
function vault(name, note, more = () => {}) {
  const [data, notes] = [path.join(tmp, name, "data"), path.join(tmp, name, "notes")];
  fs.mkdirSync(data, { recursive: true });
  fs.mkdirSync(path.join(notes, ".obsidian"), { recursive: true });
  fs.writeFileSync(path.join(notes, "t.md"), note);
  more(notes);
  const leaf = { id: "b", type: "leaf", state: { type: "markdown", state: { file: "t.md", mode: "source", source: false } } };
  const main = { id: "m", type: "split", direction: "vertical", children: [{ id: "a", type: "tabs", children: [leaf] }] };
  fs.writeFileSync(path.join(notes, ".obsidian/workspace.json"), JSON.stringify({ main, active: "b" }));
  const vaults = { "0123456789abcdef": { path: notes, ts: Date.now(), open: true } };
  fs.writeFileSync(path.join(data, "obsidian.json"), JSON.stringify({ vaults, updateDisabled: true }));
  // アプリの中で更新された版があれば、それを使う。
  const own = path.join(os.homedir(), "Library/Application Support/obsidian");
  const asar = fs.existsSync(own) ? fs.readdirSync(own).filter((f) => /^obsidian-[\d.]+\.asar$/.test(f)) : [];
  for (const f of asar) fs.copyFileSync(path.join(own, f), path.join(data, f));
  return data;
}

/** 起動して、メモの文字が画面に出るまで待つ。 */
async function launch(data) {
  const port = 20000 + Math.floor(Math.random() * 20000);
  const from = performance.now();
  app = spawn(`${APP}/Contents/MacOS/Obsidian`, [`--user-data-dir=${data}`, `--remote-debugging-port=${port}`], { stdio: "ignore" });
  let page;
  while (!page) {
    if (performance.now() - from > 30000) throw new Error("Obsidian の画面が出ませんでした");
    await sleep(5);
    const all = await fetch(`http://127.0.0.1:${port}/json`).then((r) => r.json(), () => []);
    page = all.find((t) => t.type === "page" && t.url.startsWith("app://"));
  }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, e) => ((ws.onopen = r), (ws.onerror = e)));
  const waiting = new Map();
  let id = 0;
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    waiting.get(d.id)?.(d);
  };
  const run = async (expression) => {
    const d = await new Promise((r) => {
      waiting.set(++id, r);
      ws.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
    });
    if (d.error || d.result.exceptionDetails) throw new Error(JSON.stringify(d.error ?? d.result.exceptionDetails));
    return d.result.result.value;
  };
  // 文字が入ったあと、それを描いたコマの終わりまで。
  const shown = () => run(`new Promise((done) => { const look = () => document.visibilityState === "visible" && document.querySelector(".cm-line")?.innerText.trim()
    ? requestAnimationFrame(() => setTimeout(done)) : setTimeout(look, 4); look(); })`);
  // 起動の途中で画面が読み直されることがある。
  await shown().catch((e) => (/context was destroyed/.test(e.message) ? shown() : Promise.reject(e)));
  return { took: (performance.now() - from) / 1000, run, close: () => ws.close() };
}

async function stop() {
  const gone = () => !app || app.exitCode !== null || app.signalCode !== null;
  if (!gone()) app.kill();
  for (let n = 0; !gone(); n++) {
    if (n === 100) app.kill("SIGKILL");
    await sleep(50);
  }
}

/** 起動した Obsidian の、すべてのプロセス。 */
function pids() {
  const all = sh("ps", "-Ao", "pid=,ppid=").trim().split("\n").map((l) => l.trim().split(/\s+/).map(Number));
  const mine = [app.pid];
  for (const p of mine) mine.push(...all.filter(([, parent]) => parent === p).map(([pid]) => pid));
  return mine;
}
const cpu = () =>
  sh("ps", "-o", "time=", "-p", pids().join(",")).trim().split("\n")
    .reduce((sum, t) => sum + t.trim().split(":").reduce((s, n) => s * 60 + Number(n), 0), 0);
function memory() {
  const [, size, unit] = sh("footprint", ...pids().flatMap((p) => ["-p", String(p)])).match(/Summary Footprint: ([\d.]+) (KB|MB|GB)/);
  return Math.round(size * { KB: 1 / 1024, MB: 1, GB: 1024 }[unit]);
}

const short = Array.from({ length: 100 }, (_, i) => `${i + 1} 行目は **太字** と [リンク](https://example.com) を含みます。\n`).join("");

try {
  if (want("launch")) {
    const small = vault("small", short);
    const times = [];
    for (let n = 0; n < RUNS; n++) {
      const o = await launch(small);
      if (n === 0) console.log(await o.run("document.title"));
      else times.push(o.took); // 1 回目は準備が入るので除く
      o.close();
      if (n < RUNS - 1) await sleep(500), await stop();
    }
    console.log(`起動からメモが出るまで: 中央値 ${median(times).toFixed(2)} 秒（${Math.min(...times).toFixed(2)}〜${Math.max(...times).toFixed(2)}）`);
    await sleep(25000);
    console.log(`待機中のメモリ: ${memory()} MB（全プロセス）`);
    const before = cpu();
    await sleep(10000);
    console.log(`待機中の CPU（10 秒間）: ${(cpu() - before).toFixed(2)} 秒`);
    await stop();
  }

  const long = "これは **太字** と [リンク](https://example.com) を含む行です。\n".repeat(1000);
  const line = "これは検索の速さを測るための文章です。English words too.\n";
  // どれも 1 件のメモにだけある。
  const words = ["目印七", "青空三", "夕焼五"];
  if (want("find")) {
    // tests/ui.rs の `within_cost` と同じ文章と言葉。
    const rows = (n) => `| 日付 | 名前 | 値段 | メモ |\n|---|---|---|---|\n${"| 1/2 | これの品目 | 120 | それとこれ |\n".repeat(n)}\n`;
    const [prose, cells] = [["目印七", "太字"], ["目印七", "品目"]];
    const cases = [
      ["1,000 行の文章", long, prose],
      ["10,000 行の文章", long.repeat(10), prose],
      ["100 行の表", rows(100), cells],
      ["1,000 行の表", rows(1000), cells],
    ];
    const o = await launch(vault("find", short, (notes) => cases.forEach(([, text], n) => fs.writeFileSync(path.join(notes, `f${n}.md`), `${text}目印七\n`))));
    await sleep(5000);
    for (const [n, [name, , words]] of cases.entries()) {
      for (const word of words) {
        // 言葉を打ってから探し始めるまでの待ち時間は、含めない。
        const r = await o.run(`(async () => {
          const rest = (ms) => new Promise((r) => setTimeout(r, ms));
          const count = (text, word) => text.split(word).length - 1;
          const word = ${JSON.stringify(word)};
          const [find, next, one, all] = [[], [], [], []];
          await app.workspace.activeLeaf.openFile(app.vault.getAbstractFileByPath("f${n}.md"));
          const e = app.workspace.activeEditor.editor;
          const text = e.getValue();
          for (let n = 0; n < 3; n++) {
            e.setValue(text); e.setCursor(0, 0); e.scrollTo(0, 0);
            await rest(1000);
            app.commands.executeCommandById("editor:open-search-replace");
            const s = app.workspace.activeEditor.editMode.search;
            await rest(300);
            const timed = async (to, act) => { const t = performance.now(); act(); s.updateCount(); e.cm.measure(); document.body.offsetHeight;
              to.push(performance.now() - t); await rest(200); };
            s.searchInputEl.value = word; s.replaceInputEl.value = "新";
            await timed(find, () => s.onSearchInput());
            for (let i = 0; i < 5; i++) await timed(next, () => s.findNext());
            if (count(text, word) > 1) {
              await timed(one, () => s.replaceCurrentMatch());
              if (count(e.getValue(), word) !== count(text, word) - 1) throw new Error("1 つの置換ができていません");
            }
            await timed(all, () => s.replaceAll());
            if (count(e.getValue(), word) || count(e.getValue(), "新") !== count(text, word)) throw new Error("置換ができていません");
            s.hide();
          }
          e.setValue(text);
          await rest(2500);
          return { count: count(text, word), find, next, one, all };
        })()`);
        const ms = (xs) => (xs.length ? median(xs).toFixed(1) : "-");
        console.log(`${name}、${r.count} か所: 探す ${ms(r.find)} ms、次へ ${ms(r.next)} ms、1 つ置換 ${ms(r.one)} ms、すべて置換 ${ms(r.all)} ms`);
      }
    }
    o.close();
    await stop();
  }
  for (const count of ["launch", "find"].includes(only) ? [] : only === "type" ? [1000] : [1000, 10000]) {
    const large = vault(`large${count}`, long, (notes) => {
      for (let n = 0; n < count; n++) {
        const at = [777, 333, 555].indexOf(n);
        fs.writeFileSync(path.join(notes, `${n}.md`), line.repeat(80) + (at < 0 ? "" : words[at]));
      }
    });
    let o = await launch(large);
    // 索引ができて、保存されるのを待つ。
    await o.run(`(async () => { const c = app.metadataCache; while (Object.keys(c.fileCache).length <= ${count} || c.inProgressTaskCount)
      await new Promise((r) => setTimeout(r, 100)); })()`);
    await sleep(8000);
    if (count === 1000 && want("time")) {
      // 文字を入れて、画面の配置が決まるまで。描く時間は含めない。
      const typing = await o.run(`(async () => { const ms = []; const e = app.workspace.activeEditor.editor; e.focus(); e.setCursor(0, 0);
        for (let i = 0; i < 40; i++) { const t = performance.now(); e.replaceSelection("あ"); document.body.offsetHeight;
          ms.push(performance.now() - t); await new Promise((r) => setTimeout(r, 50)); } return ms; })()`);
      console.log(`1,000 行の文章での 1 文字: 中央値 ${median(typing).toFixed(1)} ms、最大 ${Math.max(...typing).toFixed(1)} ms`);
      await sleep(3000); // 変えたメモが保存されるのを待つ
    }
    o.close();
    await stop();
    // 起動してすぐと、しばらくたってからの、最初の検索。
    for (const wait of want("time") ? [0, 10000] : []) {
      const [first, again] = [[], []];
      for (let n = 0; n < 3; n++) {
        o = await launch(large);
        await sleep(wait);
        const ms = await o.run(`(async () => { while (!app.workspace.layoutReady) await new Promise((r) => setTimeout(r, 1));
          app.internalPlugins.plugins["global-search"].instance.openGlobalSearch(""); await new Promise((r) => setTimeout(r, 1000));
          const view = app.workspace.getLeavesOfType("search")[0].view; const ms = [];
          for (const word of ${JSON.stringify(words)}) { const t = performance.now(); view.setQuery(word); view.startSearch();
            while (view.dom.working) await new Promise((r) => setTimeout(r, 1));
            ms.push(performance.now() - t);
            if (view.dom.resultDomLookup.size !== 1) throw new Error(word + " が " + view.dom.resultDomLookup.size + " 件見つかりました");
            await new Promise((r) => setTimeout(r, 1500)); } return ms; })()`);
        first.push(ms[0]);
        again.push(median(ms.slice(1)));
        o.close();
        await stop();
      }
      const show = (ms) => ms.map((n) => n.toFixed(0)).join("・");
      console.log(`${count.toLocaleString()} 件の検索、起動して ${wait / 1000 + 1} 秒後: 最初 ${show(first)} ms、2 回目から ${show(again)} ms`);
    }
    // 検索で増えるメモリと、使う CPU。手順は scripts/measure-use と同じ。開くメモは、待機中のメモリのときと同じ。
    fs.writeFileSync(path.join(tmp, `large${count}/notes/t.md`), short);
    for (let n = 0; want("search") && n < 4; n++) {
      o = await launch(large);
      await sleep(10000);
      const idle = memory();
      await o.run(`app.internalPlugins.plugins["global-search"].instance.openGlobalSearch("")`);
      await sleep(1000);
      const search = (n) => o.run(`{ const view = app.workspace.getLeavesOfType("search")[0].view; view.setQuery("${words[n % 3]}"); view.startSearch(); }`);
      const start = cpu();
      await search(0);
      await sleep(1000);
      const one = cpu();
      for (let n = 1; n <= 10; n++) await search(n), await sleep(500);
      const ten = cpu();
      const hits = await o.run(`app.workspace.getLeavesOfType("search")[0].view.dom.resultDomLookup.size`);
      if (hits !== 1) throw new Error(`${hits} 件見つかりました`);
      // 1 回目は、変えたメモの準備が入るので除く。
      if (n > 0) console.log(`${count.toLocaleString()} 件: メモリ ${idle} → ${memory()} MB、CPU 最初 ${(one - start).toFixed(2)} 秒、続く 10 回 ${(ten - one).toFixed(2)} 秒`);
      o.close();
      await stop();
    }
    // 待機中と、1 秒に 5 文字を入れる間。手順は scripts/measure-use と同じ。
    for (let n = 0; count === 1000 && want("type") && n < 4; n++) {
      o = await launch(large);
      await sleep(25000);
      const start = cpu();
      await sleep(10000);
      const [rested, idle] = [cpu(), memory()];
      await o.run(`{ const e = app.workspace.activeEditor.editor; e.focus(); e.setCursor(0, 0); }`);
      const from = cpu();
      for (let i = 0; i < 50; i++) await o.run(`app.workspace.activeEditor.editor.replaceSelection("あ")`), await sleep(200);
      const [typed, used] = [cpu(), memory()];
      await sleep(3000);
      if (!fs.readFileSync(path.join(tmp, `large${count}/notes/t.md`), "utf8").startsWith("あ".repeat(50 * (n + 1)))) throw new Error("入力した文字が保存されていません");
      if (n > 0) console.log(`${count.toLocaleString()} 件: 待機 ${idle} MB・CPU ${(rested - start).toFixed(2)} 秒、入力 ${used} MB・CPU ${(typed - from).toFixed(2)} 秒（どちらも 10 秒間）`);
      o.close();
      await stop();
    }
  }
  console.log(`アプリ: ${(Number(sh("du", "-sk", APP).split("\t")[0]) * 1024 / 1e6).toFixed(0)} MB`);
} finally {
  await stop();
  fs.rmSync(tmp, { recursive: true, force: true });
}
