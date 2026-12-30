#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Isolated-world CDP replay & user-behavior telemetry tap -> agent-browser UNIX socket."""

import base64
import json
import os
import socket
import struct
import sys
import threading
import time
import urllib.request

CDP_LIST = os.environ.get("AGENT_CDP_LIST", "http://127.0.0.1:9222/json/list")
SOCK_PATH = os.environ.get("AGENT_SOCK_PATH", "/tmp/agent-browser-harness.sock")
WORLD_NAME = "agent_harness_isolated"
BINDING = "__agentHarnessEmit"

TAP_JS_TEMPLATE = r"""(() => {
  if (globalThis.__agentTapInstalled) return;
  globalThis.__agentTapInstalled = true;
  const TAB_ID = "__TAB_ID__";

  const cssPath = (el) => {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return '#' + CSS.escape(el.id);
    const tid = el.getAttribute && (el.getAttribute('data-testid') || el.getAttribute('data-test'));
    if (tid) return `${el.tagName.toLowerCase()}[data-testid="${tid.replace(/"/g, '\\"')}"]`;
    const parts = [];
    let cur = el;
    for (let depth = 0; cur && cur.nodeType === 1 && depth < 4; depth++) {
      let seg = cur.tagName.toLowerCase();
      if (cur.id) {
        parts.unshift('#' + CSS.escape(cur.id));
        break;
      }
      const name = cur.getAttribute && cur.getAttribute('name');
      if (name) {
        seg += `[name="${name.replace(/"/g, '\\"')}"]`;
      } else if (cur.className && typeof cur.className === 'string') {
        const cls = cur.className.trim().split(/\s+/).filter(Boolean).slice(0, 2);
        if (cls.length) seg += '.' + cls.map(c => CSS.escape(c)).join('.');
      }
      if (cur.parentElement) {
        const same = Array.from(cur.parentElement.children).filter(c => c.tagName === cur.tagName);
        if (same.length > 1) {
          seg += `:nth-of-type(${same.indexOf(cur) + 1})`;
        }
      }
      parts.unshift(seg);
      cur = cur.parentElement;
    }
    return parts.join(' > ');
  };

  const emit = (op, obj) => {
    try {
      globalThis.__agentHarnessEmit(JSON.stringify({ op, data: { ts_ms: Date.now(), tabId: TAB_ID, url: location.href, ...obj } }));
    } catch {}
  };

  const mods = (ev) => ({
    alt: !!ev.altKey,
    ctrl: !!ev.ctrlKey,
    meta: !!ev.metaKey,
    shift: !!ev.shiftKey
  });

  const vp = () => ({
    w: window.innerWidth || 0,
    h: window.innerHeight || 0,
    sx: Math.round(window.scrollX || 0),
    sy: Math.round(window.scrollY || 0)
  });

  document.addEventListener('click', (ev) => {
    const t = ev.target && ev.target.closest ? (ev.target.closest('a,button,input,select,textarea,label,[role="button"],[role="link"],[role="menuitem"]') || ev.target) : ev.target;
    const v = vp();
    const x = Math.round(ev.clientX || 0);
    const y = Math.round(ev.clientY || 0);
    emit('human_click', {
      selector: cssPath(t),
      tag: t && t.tagName ? t.tagName : '',
      role: t && t.getAttribute ? (t.getAttribute('role') || '') : '',
      ariaLabel: t && t.getAttribute ? (t.getAttribute('aria-label') || '') : '',
      href: t && t.href ? String(t.href).slice(0, 300) : '',
      inputType: t && t.type ? String(t.type) : '',
      text: (t && t.innerText ? t.innerText : (t && t.value ? String(t.value) : '')).trim().slice(0, 120),
      x,
      y,
      rx: v.w ? Number((x / v.w).toFixed(4)) : 0,
      ry: v.h ? Number((y / v.h).toFixed(4)) : 0,
      pageX: Math.round(ev.pageX || (x + v.sx)),
      pageY: Math.round(ev.pageY || (y + v.sy)),
      vw: v.w,
      vh: v.h,
      scrollX: v.sx,
      scrollY: v.sy,
      button: ev.button || 0,
      modifiers: mods(ev)
    });
  }, true);

  let inputTimer = null;
  const emitInput = (t) => {
    if (!t || !t.tagName) return;
    const typ = (t.type || '').toLowerCase();
    const ac = (t.getAttribute && (t.getAttribute('autocomplete') || '')).toLowerCase();
    const sensitive = typ === 'password' || ac.includes('password') || ac.startsWith('cc-');
    const rawVal = t.isContentEditable ? (t.innerText || '') : (t.value !== undefined ? String(t.value) : '');
    emit('input_change', {
      selector: cssPath(t),
      tag: t.tagName,
      inputType: typ || (t.isContentEditable ? 'contenteditable' : ''),
      valueLen: rawVal.length,
      value: sensitive ? '[REDACTED]' : rawVal.slice(0, 200)
    });
  };
  document.addEventListener('input', (ev) => {
    const t = ev.target;
    clearTimeout(inputTimer);
    inputTimer = setTimeout(() => emitInput(t), 280);
  }, true);
  document.addEventListener('change', (ev) => {
    clearTimeout(inputTimer);
    emitInput(ev.target);
  }, true);

  document.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' || ev.key === 'Escape' || ev.key === 'Tab') {
      emit('key_press', {
        key: ev.key,
        selector: cssPath(ev.target),
        modifiers: mods(ev)
      });
    }
  }, true);

  let lastMoveTs = 0, lastMx = -999, lastMy = -999;
  document.addEventListener('mousemove', (ev) => {
    const now = Date.now();
    const x = Math.round(ev.clientX || 0);
    const y = Math.round(ev.clientY || 0);
    if (now - lastMoveTs < 160) return;
    if (Math.abs(x - lastMx) + Math.abs(y - lastMy) < 12) return;
    lastMoveTs = now;
    lastMx = x;
    lastMy = y;
    const v = vp();
    emit('mouse_move', {
      x,
      y,
      rx: v.w ? Number((x / v.w).toFixed(4)) : 0,
      ry: v.h ? Number((y / v.h).toFixed(4)) : 0,
      vw: v.w,
      vh: v.h,
      scrollX: v.sx,
      scrollY: v.sy
    });
  }, { capture: true, passive: true });

  let lastOverTs = 0, lastOverSel = '';
  document.addEventListener('mouseover', (ev) => {
    const now = Date.now();
    if (now - lastOverTs < 220) return;
    const t = ev.target && ev.target.closest ? ev.target.closest('a,button,input,select,textarea,[role="button"],[role="link"],[role="menuitem"]') : null;
    if (!t) return;
    const sel = cssPath(t);
    if (!sel || sel === lastOverSel) return;
    lastOverTs = now;
    lastOverSel = sel;
    const v = vp();
    emit('mouse_over', {
      selector: sel,
      tag: t.tagName,
      role: t.getAttribute ? (t.getAttribute('role') || '') : '',
      text: (t.innerText || '').trim().slice(0, 80),
      x: Math.round(ev.clientX || 0),
      y: Math.round(ev.clientY || 0),
      vw: v.w,
      vh: v.h
    });
  }, { capture: true, passive: true });

  let scrollTimer = null;
  window.addEventListener('scroll', () => {
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => {
      const v = vp();
      emit('scroll', { scrollX: v.sx, scrollY: v.sy, vw: v.w, vh: v.h });
    }, 250);
  }, { capture: true, passive: true });
})()"""


def send_ws(sock: socket.socket, text: str) -> None:
    payload = text.encode()
    mask = os.urandom(4)
    n = len(payload)
    if n < 126:
        hdr = bytes([0x81, 0x80 | n]) + mask
    elif n < 65536:
        hdr = struct.pack("!BBH", 0x81, 0x80 | 126, n) + mask
    else:
        hdr = struct.pack("!BBQ", 0x81, 0x80 | 127, n) + mask
    sock.sendall(hdr + bytes(payload[i] ^ mask[i % 4] for i in range(n)))


def recv_ws(sock: socket.socket) -> str | None:
    hdr = sock.recv(2)
    if len(hdr) < 2:
        return None
    ln = hdr[1] & 0x7F
    if ln == 126:
        ln = struct.unpack("!H", sock.recv(2))[0]
    elif ln == 127:
        ln = struct.unpack("!Q", sock.recv(8))[0]
    buf = bytearray()
    while len(buf) < ln:
        chunk = sock.recv(ln - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return buf.decode(errors="replace")


def record_to_harness(op: str, payload: str) -> None:
    try:
        us = socket.socket(socket.AF_UNIX)
        us.connect(SOCK_PATH)
        us.sendall(f"{op} {payload}\n".encode())
        _ = us.recv(4096)
        us.close()
    except OSError as e:
        print(f"[cdp_tap] harness ipc error: {e}", file=sys.stderr, flush=True)


def tap_tab(page: dict, active_ids: set[str]) -> None:
    tid = page["id"]
    tap_js = TAP_JS_TEMPLATE.replace("__TAB_ID__", tid.replace('"', ""))
    try:
        host_port, path = page["webSocketDebuggerUrl"].replace("ws://", "").split("/", 1)
        host, port = host_port.split(":")
        sock = socket.create_connection((host, int(port)))
        key = base64.b64encode(os.urandom(16)).decode()
        sock.sendall(
            f"GET /{path} HTTP/1.1\r\nHost: {host_port}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode()
        )
        resp = b""
        while b"\r\n\r\n" not in resp:
            resp += sock.recv(4096)

        msg_id = 0

        def cdp(method: str, params: dict | None = None) -> int:
            nonlocal msg_id
            msg_id += 1
            send_ws(sock, json.dumps({"id": msg_id, "method": method, "params": params or {}}))
            return msg_id

        def attach_isolated(frame_id: str) -> None:
            cdp("Page.createIsolatedWorld", {
                "frameId": frame_id,
                "worldName": WORLD_NAME,
                "grantUniveralAccess": False,
            })

        cdp("Page.enable")
        cdp("Runtime.enable")
        cdp("Runtime.addBinding", {"name": BINDING, "executionContextName": WORLD_NAME})
        cdp("Page.addScriptToEvaluateOnNewDocument", {
            "source": tap_js,
            "worldName": WORLD_NAME,
        })
        gt_id = cdp("Page.getFrameTree")
        main_frame = tid
        print(f"[cdp_tap] attached tab {tid}: {page.get('url')}", flush=True)
        attach_isolated(main_frame)

        while True:
            raw = recv_ws(sock)
            if raw is None:
                break
            msg = json.loads(raw)
            if msg.get("id") == gt_id and "result" in msg:
                main_frame = msg["result"]["frameTree"]["frame"]["id"]
            elif "result" in msg and "executionContextId" in msg["result"]:
                ctx_id = msg["result"]["executionContextId"]
                cdp("Runtime.evaluate", {"expression": tap_js, "contextId": ctx_id})
            elif msg.get("method") == "Page.frameNavigated":
                fr = msg.get("params", {}).get("frame", {})
                if not fr.get("parentId"):
                    main_frame = fr.get("id", main_frame)
                    attach_isolated(main_frame)
            elif msg.get("method") == "Runtime.bindingCalled":
                p = msg.get("params", {})
                if p.get("name") == BINDING:
                    raw_payload = p.get("payload", "")
                    try:
                        parsed = json.loads(raw_payload)
                        op = parsed.get("op", "human_click")
                        data_json = json.dumps(parsed.get("data", {}), ensure_ascii=False)
                        record_to_harness(op, data_json)
                    except Exception:
                        record_to_harness("human_click", raw_payload)
    except Exception:
        pass
    finally:
        active_ids.discard(tid)


def main() -> None:
    active_ids: set[str] = set()
    while True:
        try:
            tabs = json.loads(urllib.request.urlopen(CDP_LIST, timeout=5).read())
            for page in tabs:
                url = page.get("url", "")
                if (
                    page.get("type") == "page"
                    and not url.startswith("chrome-extension://")
                    and page.get("id") not in active_ids
                    and page.get("webSocketDebuggerUrl")
                ):
                    active_ids.add(page["id"])
                    threading.Thread(target=tap_tab, args=(page, active_ids), daemon=True).start()
        except Exception:
            pass
        time.sleep(0.5)


if __name__ == "__main__":
    main()
