import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

const read = file => readFileSync(new URL('../' + file, import.meta.url), 'utf8');
const appId = JSON.parse(read('appinfo-live.json')).id;
const html = read('bridge/index.html');
const js = html.match(/<script>([\s\S]*?)<\/script>/)[1];

// Exercise the exact uploaded page with the documented callback interface.
function page({ hidden = false, covered = false, storage = new Map(), kit = true } = {}) {
    let now = 100000;
    const calls = [];
    const timers = new Map();
    const events = {};
    const nodes = {};
    const document = {
        body: {},
        hidden,
        getElementById(id) {
            assert.ok(html.includes('id="' + id + '"'));
            return nodes[id] ??= { focus() { document.activeElement = this; } };
        },
        addEventListener(name, fn) { events[name] = fn; },
    };
    const window = {
        sessionStorage: {
            getItem(key) { return storage.get(key); },
            setItem(key, value) { storage.set(key, value); },
        },
        Glasshouse: kit && {
            isCovered: () => covered,
            onHome(fn) { events.home = fn; },
            onCovered(fn) { events.covered = fn; },
            catalogue(cb) { calls.push({ kind: 'catalogue', cb }); },
            open(kind, id, cb) { calls.push({ kind, id, cb }); },
            lgHome(cb) { calls.push({ kind: 'lg', cb }); },
        },
    };
    runInNewContext(js, {
        document, window, Date: { now: () => now },
        setTimeout(fn, ms) { timers.set(fn, now + ms); return fn; },
        clearTimeout(fn) { timers.delete(fn); },
    });
    return {
        events, calls, nodes, timers, storage,
        text: () => nodes.status.textContent,
        kinds: () => calls.map(c => c.kind),
        tick(ms) {
            now += ms;
            for (const [fn, time] of timers) {
                if (time <= now) {
                    timers.delete(fn);
                    fn();
                }
            }
        },
        visible(value) {
            document.hidden = !value;
            events.visibilitychange();
        },
        key(keyCode, repeat = false) { events.keydown({ keyCode, repeat, preventDefault() {} }); },
        installed() { calls.at(-1).cb(null, { apps: [{ id: 'another.app' }, { id: appId }] }); },
    };
}

test('no launcher API leaves setup instructions and sends no commands', () => {
    const p = page({ kit: false });
    assert.deepEqual(p.calls, []);
    assert.equal(p.timers.size, 0);
    assert.match(html, /Upload this page/);
});

test('one launch targets the packaged app, duplicate events and Back out of Crystal do not reopen it', () => {
    const p = page();
    p.events.home();
    p.key(13);
    p.installed();
    p.events.home();
    assert.deepEqual(p.kinds(), ['catalogue', 'app']);
    assert.equal(p.calls[1].id, appId);
    p.calls[1].cb(null);
    p.events.covered(true);
    assert.equal(p.timers.size, 0);
    p.events.covered(false);
    p.events.home(); // Rapid return after an unsuccessful native start.
    assert.deepEqual(p.kinds(), ['catalogue', 'app']);
    assert.deepEqual(page({ storage: p.storage }).calls, []);
    p.tick(30000);
    p.visible(false);
    p.visible(true);
    assert.equal(p.calls.length, 2);
    p.events.home();
    p.installed();
    assert.deepEqual(p.kinds(), ['catalogue', 'app', 'catalogue', 'app']);
});

test('a missing app, list failure or rejected launch leaves a manual retry', () => {
    const p = page();
    p.calls[0].cb(null, { apps: [] });
    assert.match(p.text(), /Install/);
    p.key(13, true);
    assert.equal(p.calls.length, 1);
    p.key(13);
    p.calls[1].cb(new Error('unavailable'));
    assert.match(p.text(), /app list/);
    p.nodes.open.onclick();
    p.installed();
    p.calls[3].cb(new Error('refused'));
    assert.match(p.text(), /could not open/);
    assert.equal(p.timers.size, 0);
    p.key(39);
    p.key(13);
    assert.equal(p.calls.at(-1).kind, 'lg');
    p.calls.at(-1).cb(new Error('unavailable'));
    assert.match(p.text(), /LG Home/);
});

test('stalled launches time out even after a successful request, and ignore stale replies', () => {
    const p = page();
    const late = p.calls[0].cb;
    p.tick(10000);
    p.key(13);
    late(null, { apps: [{ id: appId }] });
    assert.deepEqual(p.kinds(), ['catalogue', 'catalogue']);
    p.installed();
    p.calls[2].cb(null);
    p.tick(1600);
    assert.match(p.text(), /Opening/);
    p.tick(8400);
    assert.match(p.text(), /did not appear/);
    p.nodes.lg.onclick();
    assert.equal(p.calls.at(-1).kind, 'lg');
});

test('Back works while waiting for the catalogue and supersedes the pending request', () => {
    const p = page();
    p.key(461);
    p.key(461);
    p.calls[0].cb(null, { apps: [{ id: appId }] });
    assert.deepEqual(p.kinds(), ['catalogue', 'lg']);
    p.visible(false);
    p.key(13);
    p.visible(true);
    assert.equal(p.timers.size, 0);
    assert.equal(p.calls.length, 2);
});

test('hidden or covered pages never open an app and can honour a deferred Home request', () => {
    const p = page({ hidden: true, covered: true });
    p.visible(true);
    assert.deepEqual(p.calls, []);
    p.events.covered(false);
    p.visible(false);
    p.installed();
    assert.deepEqual(p.kinds(), ['catalogue']);
    p.tick(30000);
    p.events.home();
    assert.equal(p.calls.length, 1);
    p.visible(true);
    assert.deepEqual(p.kinds(), ['catalogue', 'catalogue']);
});
