/**
 * Injected Smart Context Menu script for Google Antigravity 2.0 Desktop & Antigravity IDE.
 *
 * - Embedded at compile time into the Rust daemon via `include_str!("injected_menu.js")`.
 * - Zero `innerHTML` (Trusted Types & CSP compliant).
 * - Isolated inside an open ShadowRoot (`#agy-smart-context-menu-host`) with adaptive dark/light polarity.
 * - Hold `Shift` + Right-Click at any time to bypass and show the host's native context menu.
 */

function injectedMain(CFG) {
  const GLOBAL_KEY = '__AGY_SMART_CTX_MENU__';
  const HOST_ID = 'agy-smart-context-menu-host';

  const prev = window[GLOBAL_KEY];
  if (prev && prev.version === CFG.version) {
    prev.updateConfig(CFG);
    return { status: 'updated', pendingRpc: prev.drainQueue() };
  }
  if (prev && typeof prev.dispose === 'function') {
    try {
      prev.dispose();
    } catch {}
  }

  let liveCfg = { ...CFG };
  const rpcQueue = [];
  const rpcWaiters = new Map();
  let rpcSeq = 0;

  // --- SVG Icon Definitions (24x24 stroke paths) ---
  const ICONS = {
    folder: ['M3 7v10a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-6l-2-2H5a2 2 0 0 0-2 2Z'],
    open: ['M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6', 'M15 3h6v6', 'M10 14 21 3'],
    app: ['M4 5a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5Z', 'M4 9h16', 'M8 6h.01', 'M11 6h.01'],
    terminal: ['m5 8 5 4-5 4', 'M12 16h7'],
    copy: ['M9 9h10a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H9a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2Z', 'M5 15H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v1'],
    quote: ['M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v10Z'],
    search: ['M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16Z', 'm21 21-4.3-4.3'],
    code: ['m16 18 6-6-6-6', 'm8 6-6 6 6 6'],
    cut: ['M6 9a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z', 'M6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z', 'M20 4 8.12 15.88', 'M14.47 14.48 20 20', 'M8.12 8.12 12 12'],
    paste: ['M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2', 'M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1Z'],
    selectAll: ['M4 4h4', 'M14 4h2', 'M20 4v4', 'M20 14v2', 'M20 20h-4', 'M10 20H8', 'M4 20v-4', 'M4 10V8', 'M9 9h6v6H9z'],
    chevron: ['m9 18 6-6-6-6'],
    fileBadge: ['M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z', 'M14 2v6h6'],
  };

  function makeIcon(name, size = 15) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', String(size));
    svg.setAttribute('height', String(size));
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '1.85');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    for (const d of ICONS[name] || []) {
      const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
      p.setAttribute('d', d);
      svg.appendChild(p);
    }
    return svg;
  }

  // --- CSS Styles inside Shadow DOM ---
  const MENU_CSS = [
    ':host {',
    '  all: initial;',
    '  position: fixed;',
    '  inset: 0;',
    '  width: 0;',
    '  height: 0;',
    '  z-index: 2147483640;',
    '  pointer-events: none;',
    '  font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, sans-serif;',
    '}',
    '.ctx-root {',
    '  --bg: rgba(24, 26, 32, 0.96);',
    '  --fg: #eef2f6;',
    '  --muted: #94a3b8;',
    '  --border: rgba(148, 163, 184, 0.2);',
    '  --hover-bg: rgba(56, 189, 248, 0.16);',
    '  --hover-fg: #ffffff;',
    '  --accent: #38bdf8;',
    '  --shadow: 0 12px 32px rgba(0, 0, 0, 0.42), 0 2px 8px rgba(0, 0, 0, 0.24);',
    '  color: var(--fg);',
    '  font-size: 13px;',
    '  line-height: 1.35;',
    '  user-select: none;',
    '}',
    '.ctx-root[data-theme="light"] {',
    '  --bg: rgba(255, 255, 255, 0.97);',
    '  --fg: #1e293b;',
    '  --muted: #64748b;',
    '  --border: rgba(15, 23, 42, 0.12);',
    '  --hover-bg: rgba(14, 165, 233, 0.12);',
    '  --hover-fg: #0f172a;',
    '  --accent: #0284c7;',
    '  --shadow: 0 10px 28px rgba(15, 23, 42, 0.15), 0 2px 6px rgba(15, 23, 42, 0.08);',
    '}',
    '.menu-box, .submenu-box {',
    '  position: fixed;',
    '  min-width: 204px;',
    '  max-width: 304px;',
    '  padding: 5px;',
    '  background: var(--bg);',
    '  color: var(--fg);',
    '  border: 1px solid var(--border);',
    '  border-radius: 10px;',
    '  box-shadow: var(--shadow);',
    '  backdrop-filter: blur(16px);',
    '  -webkit-backdrop-filter: blur(16px);',
    '  pointer-events: auto;',
    '  box-sizing: border-box;',
    '  animation: menuFadeIn 95ms cubic-bezier(0.16, 1, 0.3, 1);',
    '}',
    '@keyframes menuFadeIn {',
    '  from { opacity: 0; transform: scale(0.97); }',
    '  to { opacity: 1; transform: scale(1); }',
    '}',
    '.menu-header {',
    '  display: flex;',
    '  align-items: center;',
    '  gap: 6px;',
    '  padding: 5px 9px 6px;',
    '  margin-bottom: 3px;',
    '  border-bottom: 1px solid var(--border);',
    '  color: var(--muted);',
    '  font-size: 11.5px;',
    '  font-weight: 500;',
    '}',
    '.menu-header svg { flex-shrink: 0; color: var(--accent); }',
    '.menu-header-text {',
    '  overflow: hidden;',
    '  text-overflow: ellipsis;',
    '  white-space: nowrap;',
    '  flex: 1;',
    '}',
    '.menu-sep { height: 1px; margin: 4px 6px; background: var(--border); }',
    '.menu-item {',
    '  position: relative;',
    '  display: flex;',
    '  align-items: center;',
    '  gap: 9px;',
    '  width: 100%;',
    '  padding: 6.5px 9px;',
    '  border: none;',
    '  border-radius: 6px;',
    '  background: transparent;',
    '  color: var(--fg);',
    '  font: inherit;',
    '  font-size: 13px;',
    '  text-align: left;',
    '  cursor: pointer;',
    '  box-sizing: border-box;',
    '  transition: background-color 60ms ease, color 60ms ease;',
    '}',
    '.menu-item:hover, .menu-item[data-open="1"] {',
    '  background: var(--hover-bg);',
    '  color: var(--hover-fg);',
    '}',
    '.menu-item:focus-visible { outline: 1px solid var(--accent); background: var(--hover-bg); }',
    '.menu-icon {',
    '  display: inline-flex;',
    '  align-items: center;',
    '  justify-content: center;',
    '  width: 16px;',
    '  height: 16px;',
    '  flex-shrink: 0;',
    '  color: var(--muted);',
    '}',
    '.menu-item:hover .menu-icon, .menu-item[data-open="1"] .menu-icon { color: var(--accent); }',
    '.menu-label { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }',
    '.menu-hint { flex-shrink: 0; font-size: 11px; color: var(--muted); margin-left: 6px; }',
    '.menu-chevron { display: inline-flex; align-items: center; color: var(--muted); margin-left: 4px; }',
    '.toast {',
    '  position: fixed;',
    '  right: 18px;',
    '  bottom: 18px;',
    '  max-width: 340px;',
    '  padding: 8px 13px;',
    '  border-radius: 8px;',
    '  background: var(--bg);',
    '  color: var(--fg);',
    '  border: 1px solid var(--border);',
    '  box-shadow: var(--shadow);',
    '  backdrop-filter: blur(14px);',
    '  font-size: 12.5px;',
    '  pointer-events: none;',
    '  opacity: 0;',
    '  transform: translateY(6px);',
    '  transition: opacity 140ms ease, transform 140ms ease;',
    '}',
    '.toast[data-show="1"] { opacity: 1; transform: translateY(0); }',
    '.toast[data-err="1"] { border-color: rgba(239, 68, 68, 0.45); }',
  ].join('\n');

  // --- Mount Shadow Host ---
  document.getElementById(HOST_ID)?.remove?.();
  const hostEl = document.createElement('div');
  hostEl.id = HOST_ID;
  hostEl.setAttribute('data-agy-ctx-host', '1');
  const shadow = hostEl.attachShadow({ mode: 'open' });

  let sheetApplied = false;
  if (typeof CSSStyleSheet === 'function' && Array.isArray(shadow.adoptedStyleSheets)) {
    try {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(MENU_CSS);
      shadow.adoptedStyleSheets = [sheet];
      sheetApplied = true;
    } catch {}
  }
  if (!sheetApplied) {
    const st = document.createElement('style');
    st.textContent = MENU_CSS;
    shadow.appendChild(st);
  }

  const rootWrap = document.createElement('div');
  rootWrap.className = 'ctx-root';
  shadow.appendChild(rootWrap);

  const toastEl = document.createElement('div');
  toastEl.className = 'toast';
  rootWrap.appendChild(toastEl);

  function ensureHostAttached() {
    if (!hostEl.isConnected && document.body) {
      document.body.appendChild(hostEl);
    }
  }
  ensureHostAttached();

  let toastTimer = null;
  function showToast(msg, isError = false) {
    if (!msg) return;
    ensureHostAttached();
    syncThemePolarity();
    toastEl.textContent = msg;
    if (isError) toastEl.setAttribute('data-err', '1');
    else toastEl.removeAttribute('data-err');
    toastEl.setAttribute('data-show', '1');
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(() => {
      toastEl.removeAttribute('data-show');
    }, 1900);
  }

  // --- Detect Host Light / Dark Polarity ---
  function syncThemePolarity() {
    let scheme = '';
    const els = [
      document.body,
      document.documentElement,
      document.querySelector?.('.monaco-workbench') || null,
    ];
    for (const el of els) {
      if (!el || scheme) continue;
      const vk = String(el.getAttribute?.('data-vscode-theme-kind') || '').toLowerCase();
      if (vk.includes('light')) {
        scheme = 'light';
        break;
      }
      if (vk.includes('dark') || vk.includes('high-contrast')) {
        scheme = 'dark';
        break;
      }
      const dt = String(
        el.getAttribute?.('data-theme') || el.getAttribute?.('data-color-mode') || ''
      ).toLowerCase();
      if (dt.includes('light')) {
        scheme = 'light';
        break;
      }
      if (dt.includes('dark')) {
        scheme = 'dark';
        break;
      }
      const cls = typeof el.className === 'string' ? el.className.toLowerCase() : '';
      if (/\b(light|vs-light|vscode-light)\b/.test(cls)) {
        scheme = 'light';
        break;
      }
      if (/\b(dark|vs-dark|vscode-dark)\b/.test(cls)) {
        scheme = 'dark';
        break;
      }
    }
    if (!scheme && typeof window.getComputedStyle === 'function' && document.body) {
      const bg = window.getComputedStyle(document.body).backgroundColor || '';
      const m = bg.match(/rgba?\((\d+),\s*(\d+),\s*(\d+)/i);
      if (m) {
        const lum = 0.299 * Number(m[1]) + 0.587 * Number(m[2]) + 0.114 * Number(m[3]);
        scheme = lum > 150 ? 'light' : 'dark';
      }
    }
    rootWrap.setAttribute('data-theme', scheme === 'light' ? 'light' : 'dark');
  }

  // --- Loopback HTTP + CDP Queue Dual-Mode RPC ---
  async function callDaemon(action, payload = {}) {
    const port = Number(liveCfg.port || 0);
    const token = String(liveCfg.token || '');
    if (port > 0 && token && typeof window.fetch === 'function') {
      const ctrl = typeof AbortController === 'function' ? new AbortController() : null;
      const timer = ctrl ? setTimeout(() => ctrl.abort(), 3000) : null;
      try {
        const res = await window.fetch('http://127.0.0.1:' + port + '/rpc', {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            'X-Agy-Ctx-Token': token,
          },
          body: JSON.stringify({ action, ...payload }),
          ...(ctrl ? { signal: ctrl.signal } : {}),
        });
        if (res.ok) {
          return await res.json();
        }
      } catch {
        // Fall through to CDP queue transport if CSP blocks loopback fetch
      } finally {
        if (timer) clearTimeout(timer);
      }
    }

    return new Promise((resolve) => {
      const id = 'rpc_' + ++rpcSeq + '_' + Date.now();
      const timeout = setTimeout(() => {
        rpcWaiters.delete(id);
        resolve({ ok: false, message: '后台服务响应超时' });
      }, 4500);
      rpcWaiters.set(id, { resolve, timeout });
      rpcQueue.push({ id, action, payload });
    });
  }

  // --- Path Parsing & Target Detection Helpers ---
  const WIN_PATH_CANDIDATE_RE =
    /^(?:file:\/\/\/?[^\r\n"'<>]+|(?:vscode|cursor|antigravity):\/\/file\/[^\r\n"'<>]+|[a-zA-Z]:[\\/][^\r\n"'*?<>|]+|\\\\[^\\/\r\n]+\\[^\\/\r\n]+[^\r\n"'*?<>|]*|~[\\/][^\r\n"'*?<>|]+|%(?:USERPROFILE|APPDATA|LOCALAPPDATA|TEMP|TMP|ProgramFiles|SystemRoot)%[\\/][^\r\n"'*?<>|]+)$/i;

  const POSIX_PATH_CANDIDATE_RE =
    /^(?:file:\/\/\/?[^\r\n"'<>]+|(?:vscode|cursor|antigravity):\/\/file\/[^\r\n"'<>]+|\/(?:Users|home|opt|etc|var|tmp|mnt|media|root|srv|usr|workspace|projects?|repos?)(?:\/[^\r\n"'<>]*)?|~\/[^\r\n"'<>]+)$/i;

  function parseClientFileCandidate(rawVal) {
    if (typeof rawVal !== 'string') return null;
    let s = rawVal.trim();
    if (!s || s.length > 1024 || /[\r\n]/.test(s)) return null;

    if (
      (s.startsWith('"') && s.endsWith('"')) ||
      (s.startsWith("'") && s.endsWith("'")) ||
      (s.startsWith('`') && s.endsWith('`'))
    ) {
      s = s.slice(1, -1).trim();
    }
    s = s.replace(/[),;。，；]+$/, '');

    const isWin = liveCfg.platform === 'win32';
    if (!(isWin ? WIN_PATH_CANDIDATE_RE : POSIX_PATH_CANDIDATE_RE).test(s)) return null;

    let line = 0;
    const hashMatch = s.match(/#L(\d+)(?:C\d+)?(?:-L?\d+)?$/i);
    if (hashMatch) {
      line = Number(hashMatch[1]) || 0;
      s = s.slice(0, hashMatch.index);
    }

    let displayPath = s;
    if (/^file:\/\//i.test(s)) {
      try {
        const u = new URL(s);
        if (!line && u.hash) {
          const hm = u.hash.match(/^#L?(\d+)/i);
          if (hm) line = Number(hm[1]) || 0;
        }
        let p = decodeURIComponent(u.pathname || '');
        if (/^\/[a-zA-Z]:/.test(p)) p = p.slice(1);
        if (isWin) p = p.replace(/\//g, '\\');
        displayPath = p;
      } catch {
        displayPath = decodeURIComponent(s.replace(/^file:\/\/(?:localhost)?\/?/i, ''));
      }
    } else if (/^(?:vscode|cursor|antigravity):\/\/file\//i.test(s)) {
      let rest = s.replace(/^(?:vscode|cursor|antigravity):\/\/file\/+/i, '');
      try {
        rest = decodeURIComponent(rest);
      } catch {}
      const lm = rest.match(/:(\d+)(?::\d+)?$/);
      if (lm) {
        if (!line) line = Number(lm[1]) || 0;
        rest = rest.slice(0, lm.index);
      }
      displayPath = /^[a-zA-Z]:/.test(rest)
        ? isWin
          ? rest.replace(/\//g, '\\')
          : rest
        : '/' + rest.replace(/^\/+/, '');
    } else {
      const tailLine = isWin
        ? displayPath.match(/^([a-zA-Z]:[\\/][^:*?"<>|]+?):(\d+)(?::\d+)?$/)
        : displayPath.match(/^(\/[^:]+?):(\d+)(?::\d+)?$/);
      if (tailLine) {
        displayPath = tailLine[1];
        if (!line) line = Number(tailLine[2]) || 0;
      }
      if (isWin && /^[a-zA-Z]:[\\/]/.test(displayPath)) {
        displayPath = displayPath.replace(/\//g, '\\');
      }
    }

    if (
      (displayPath === '~' || displayPath.startsWith('~/') || displayPath.startsWith('~\\')) &&
      liveCfg.homeDir
    ) {
      const rest = displayPath.slice(1).replace(/^[\\/]+/, '');
      const sep = isWin ? '\\' : '/';
      displayPath = rest
        ? liveCfg.homeDir + sep + rest.replace(/[\\/]/g, sep)
        : liveCfg.homeDir;
    }
    if (isWin && liveCfg.winEnv && /%[^%]+%/.test(displayPath)) {
      displayPath = displayPath.replace(/%([^%]+)%/g, (full, k) => {
        const hit = liveCfg.winEnv[String(k || '').toUpperCase()];
        return hit || full;
      });
    }

    const parts = displayPath.split(/[\\/]/).filter(Boolean);
    const basename = parts[parts.length - 1] || displayPath;
    return {
      raw: rawVal.trim(),
      path: displayPath,
      basename,
      line,
    };
  }

  function extractPathFromObjectValue(val, depth = 0) {
    if (!val || depth > 2) return null;
    if (typeof val === 'string') {
      return parseClientFileCandidate(val);
    }
    if (typeof val === 'object') {
      if (typeof val.fsPath === 'string' && (!val.scheme || val.scheme === 'file')) {
        const hit = parseClientFileCandidate(val.fsPath);
        if (hit) return hit;
      }
      if (val.scheme === 'file' && typeof val.path === 'string') {
        const p =
          liveCfg.platform === 'win32' && /^\/[a-zA-Z]:/.test(val.path)
            ? val.path.slice(1)
            : val.path;
        const hit = parseClientFileCandidate(p);
        if (hit) return hit;
      }
      const priorityKeys = [
        'filePath',
        'filepath',
        'absolutePath',
        'fullPath',
        'targetPath',
        'fsPath',
        'uri',
        'fileUri',
        'href',
        'path',
        'url',
        'resource',
        'file',
        'item',
      ];
      for (const k of priorityKeys) {
        if (Object.prototype.hasOwnProperty.call(val, k) && val[k] != null) {
          const hit = extractPathFromObjectValue(val[k], depth + 1);
          if (hit) {
            const lineCand = Number(val.line || val.startLine || val.lineNumber || 0);
            if (!hit.line && Number.isInteger(lineCand) && lineCand > 0) {
              hit.line = lineCand;
            }
            return hit;
          }
        }
      }
    }
    return null;
  }

  function isCompactElement(el) {
    if (!el || typeof el.getBoundingClientRect !== 'function') return true;
    const r = el.getBoundingClientRect();
    return r.height <= 115;
  }

  function resolveFileFromDomAndReact(target, selectedText) {
    const attrNames = [
      'href',
      'src',
      'data-filepath',
      'data-file-path',
      'data-full-path',
      'data-target-path',
      'data-path',
      'data-file',
      'data-uri',
      'data-href',
      'data-url',
      'title',
      'aria-label',
    ];
    let cur = target;
    for (let depth = 0; depth < 7 && cur && cur !== document.body; depth += 1) {
      if (depth > 0 && !isCompactElement(cur)) break;
      if (typeof cur.getAttribute === 'function') {
        for (const attr of attrNames) {
          const raw = cur.getAttribute(attr);
          if (raw) {
            const parsed = parseClientFileCandidate(raw);
            if (parsed) return parsed;
          }
        }
      }
      cur = cur.parentElement;
    }

    cur = target;
    for (let depth = 0; depth < 6 && cur && cur !== document.body; depth += 1) {
      if (depth > 0 && !isCompactElement(cur)) break;
      let ownKeys = [];
      try {
        ownKeys = Object.keys(cur);
      } catch {}
      for (const key of ownKeys) {
        if (key.startsWith('__reactProps$')) {
          const hit = extractPathFromObjectValue(cur[key], 0);
          if (hit) return hit;
        } else if (key.startsWith('__reactFiber$')) {
          let fiber = cur[key];
          for (let f = 0; f < 5 && fiber; f += 1) {
            if (fiber.stateNode instanceof Element && !isCompactElement(fiber.stateNode)) {
              break;
            }
            const hit = extractPathFromObjectValue(fiber.memoizedProps, 0);
            if (hit) return hit;
            fiber = fiber.return;
          }
        }
      }
      cur = cur.parentElement;
    }

    const codeEl = target?.closest?.('code');
    if (codeEl && !codeEl.closest('pre')) {
      const codeHit = parseClientFileCandidate(codeEl.textContent || '');
      if (codeHit) return codeHit;
    }

    if (selectedText) {
      const selHit = parseClientFileCandidate(selectedText);
      if (selHit) return selHit;
    }

    return null;
  }

  function resolveEditableTarget(target) {
    if (!target || !(target instanceof Element)) return null;
    const input = target.closest('textarea, input');
    if (input) {
      const tag = input.tagName.toLowerCase();
      if (tag === 'textarea') {
        return { kind: 'input', el: input, readOnly: input.readOnly || input.disabled };
      }
      const type = String(input.getAttribute('type') || 'text').toLowerCase();
      const textTypes = new Set(['text', 'search', 'url', 'email', 'tel', 'password', 'number']);
      if (textTypes.has(type)) {
        return { kind: 'input', el: input, readOnly: input.readOnly || input.disabled };
      }
    }
    const editable = target.closest('[contenteditable="true"], [contenteditable="plaintext-only"]');
    if (editable) {
      return { kind: 'contenteditable', el: editable, readOnly: false };
    }
    return null;
  }

  function readActiveSelectionText(editableInfo) {
    if (editableInfo?.kind === 'input') {
      const el = editableInfo.el;
      try {
        const s = el.selectionStart ?? 0;
        const e = el.selectionEnd ?? 0;
        if (e > s) return String(el.value || '').slice(s, e);
      } catch {}
    }
    try {
      return String(window.getSelection?.()?.toString?.() || '');
    } catch {
      return '';
    }
  }

  function resolveExternalUrl(target, selectedText) {
    const link = target?.closest?.('a[href]');
    if (link) {
      const href = String(link.getAttribute('href') || '').trim();
      if (
        /^https?:\/\//i.test(href) &&
        !/^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d+\/c\//i.test(href)
      ) {
        return href;
      }
    }
    const trimmed = String(selectedText || '').trim();
    if (/^https?:\/\/[^\s<>"]+$/i.test(trimmed)) {
      return trimmed;
    }
    return '';
  }

  function resolveImageInfo(target) {
    const img = target?.closest?.('img');
    if (!img) return null;
    const rawSrc = String(img.currentSrc || img.getAttribute?.('src') || img.src || '').trim();
    if (!rawSrc) return null;
    const isHttp = /^https?:\/\//i.test(rawSrc);
    const isData = /^data:image\//i.test(rawSrc);
    if (!isHttp && !isData) return null;
    return { el: img, src: rawSrc, isHttp };
  }

  async function copyImageToClipboard(imgInfo) {
    try {
      if (!navigator.clipboard || typeof navigator.clipboard.write !== 'function' || typeof ClipboardItem !== 'function') {
        showToast('当前环境不支持直接复制图片', true);
        return;
      }
      let pngBlob = null;
      const el = imgInfo.el;
      if (el && el.complete && el.naturalWidth > 0 && typeof document.createElement === 'function') {
        try {
          const canvas = document.createElement('canvas');
          canvas.width = el.naturalWidth;
          canvas.height = el.naturalHeight;
          const ctx2d = canvas.getContext('2d');
          if (ctx2d) {
            ctx2d.drawImage(el, 0, 0);
            pngBlob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
          }
        } catch {
          // Cross-origin tainted canvas falls back to fetch
        }
      }
      if (!pngBlob && typeof window.fetch === 'function') {
        const res = await window.fetch(imgInfo.src);
        if (res.ok) {
          const blob = await res.blob();
          if (blob.type === 'image/png') {
            pngBlob = blob;
          } else if (typeof createImageBitmap === 'function') {
            const bmp = await createImageBitmap(blob);
            const canvas = document.createElement('canvas');
            canvas.width = bmp.width;
            canvas.height = bmp.height;
            const ctx2d = canvas.getContext('2d');
            ctx2d?.drawImage(bmp, 0, 0);
            pngBlob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
            bmp.close?.();
          }
        }
      }
      if (!pngBlob) {
        showToast('无法读取图片像素（可能受跨域限制）', true);
        return;
      }
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': pngBlob })]);
      showToast('✓ 已复制图片');
    } catch {
      showToast('复制图片失败', true);
    }
  }

  function shouldPassThroughToHost(e) {
    if (e.shiftKey) return true;
    const t = e.target;
    if (!(t instanceof Element)) return false;

    if (
      t.closest(
        '#ag-usage-monitor-capsule, #ag-usage-monitor-portal, [data-ag-overlay-host="1"], .wm-zone-satellite'
      )
    ) {
      return true;
    }

    if (
      t.closest(
        '[data-testid^="conversation-row-"], [role="menu"], [data-radix-popper-content-wrapper]'
      )
    ) {
      return true;
    }

    if (document.querySelector?.('.monaco-workbench')) {
      const inChatSurface = Boolean(
        t.closest(
          '[data-testid="conversation-view"], .interactive-session, .chat-widget, [class*="cascade"], a[href^="file:"]'
        )
      );
      if (!inChatSurface) return true;
    }

    return false;
  }

  // --- Clipboard & Composer Helpers ---
  async function copyTextReliable(text, successToast = '✓ 已复制') {
    const str = String(text ?? '');
    if (!str) return;
    let ok = false;
    try {
      if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
        await navigator.clipboard.writeText(str);
        ok = true;
      }
    } catch {}

    if (!ok) {
      try {
        const ta = document.createElement('textarea');
        ta.value = str;
        ta.setAttribute('readonly', '');
        ta.style.cssText = 'position:fixed;left:-9999px;top:-9999px;opacity:0;';
        document.body.appendChild(ta);
        ta.select();
        ok = document.execCommand('copy');
        ta.remove();
      } catch {}
    }

    if (!ok) {
      const res = await callDaemon('write_clipboard', { text: str });
      ok = Boolean(res?.ok);
    }

    showToast(ok ? successToast : '复制失败', !ok);
  }

  async function readClipboardReliable() {
    try {
      if (navigator.clipboard && typeof navigator.clipboard.readText === 'function') {
        const txt = await navigator.clipboard.readText();
        if (typeof txt === 'string') return txt;
      }
    } catch {}
    const res = await callDaemon('read_clipboard');
    return res?.ok ? String(res.text || '') : '';
  }

  function insertTextIntoEditable(el, text, appendAtEnd = false) {
    if (!el || !text) return false;
    el.focus();

    if (el.tagName?.toLowerCase() === 'textarea' || el.tagName?.toLowerCase() === 'input') {
      const curVal = String(el.value || '');
      if (appendAtEnd) {
        try {
          el.selectionStart = curVal.length;
          el.selectionEnd = curVal.length;
        } catch {}
      }
      const prefix = appendAtEnd && curVal && !curVal.endsWith('\n') ? '\n' : '';
      const payload = prefix + text;
      const before = el.value;
      let inserted = false;
      try {
        inserted = document.execCommand('insertText', false, payload);
      } catch {}
      if (!inserted || el.value === before) {
        const start = appendAtEnd ? curVal.length : (el.selectionStart ?? curVal.length);
        const end = appendAtEnd ? curVal.length : (el.selectionEnd ?? curVal.length);
        const next = curVal.slice(0, start) + payload + curVal.slice(end);
        const proto =
          el.tagName.toLowerCase() === 'textarea'
            ? window.HTMLTextAreaElement?.prototype
            : window.HTMLInputElement?.prototype;
        const setter = proto && Object.getOwnPropertyDescriptor(proto, 'value')?.set;
        if (setter) setter.call(el, next);
        else el.value = next;
        const caret = start + payload.length;
        try {
          el.setSelectionRange(caret, caret);
        } catch {}
        el.dispatchEvent(
          new InputEvent('input', { bubbles: true, data: payload, inputType: 'insertText' })
        );
      }
      return true;
    }

    try {
      const sel = window.getSelection();
      if (appendAtEnd && sel) {
        const range = document.createRange();
        range.selectNodeContents(el);
        range.collapse(false);
        sel.removeAllRanges();
        sel.addRange(range);
      }
      const existing = String(el.textContent || '').trim();
      const payload = appendAtEnd && existing ? '\n' + text : text;
      const ok = document.execCommand('insertText', false, payload);
      if (!ok) {
        el.dispatchEvent(
          new InputEvent('beforeinput', {
            bubbles: true,
            cancelable: true,
            inputType: 'insertText',
            data: payload,
          })
        );
      }
      return true;
    } catch {
      return false;
    }
  }

  function findHostComposerEditor() {
    const candidates = Array.from(
      document.querySelectorAll('textarea:not([disabled]):not([readonly]), [contenteditable="true"]')
    );
    let best = null;
    let bestScore = -Infinity;
    const vh = window.innerHeight || 800;
    for (const el of candidates) {
      if (hostEl.contains(el)) continue;
      const r = el.getBoundingClientRect();
      if (r.width < 140 || r.height < 16 || r.height > 420) continue;
      if (r.bottom < 60 || r.top > vh) continue;
      const score = r.bottom + r.width * 0.25;
      if (score > bestScore) {
        bestScore = score;
        best = el;
      }
    }
    return best;
  }

  function quoteSelectionToComposer(selectedText) {
    const clean = String(selectedText || '').trim();
    if (!clean) return;
    const quoted =
      clean
        .split(/\r?\n/)
        .map((line) => '> ' + line)
        .join('\n') + '\n\n';
    const composer = findHostComposerEditor();
    if (!composer) {
      void copyTextReliable(quoted, '未找到输入框，已将引用格式复制到剪贴板');
      return;
    }
    const ok = insertTextIntoEditable(composer, quoted, true);
    showToast(ok ? '✓ 已引用到输入框' : '引用插入失败', !ok);
  }

  // --- Active Menu State & Rendering ---
  let activeMenuEl = null;
  let activeSubmenuEl = null;

  function closeMenu() {
    if (activeSubmenuEl) {
      activeSubmenuEl.remove();
      activeSubmenuEl = null;
    }
    if (activeMenuEl) {
      activeMenuEl.remove();
      activeMenuEl = null;
    }
  }

  function positionBoxWithinViewport(boxEl, x, y) {
    const vw = window.innerWidth || 1024;
    const vh = window.innerHeight || 768;
    boxEl.style.left = '0px';
    boxEl.style.top = '0px';
    const rect = boxEl.getBoundingClientRect();
    const left = Math.max(6, Math.min(x, vw - rect.width - 8));
    const top = Math.max(6, Math.min(y, vh - rect.height - 8));
    boxEl.style.left = Math.round(left) + 'px';
    boxEl.style.top = Math.round(top) + 'px';
  }

  function openSubmenu(anchorBtn, subItems) {
    if (activeSubmenuEl) {
      activeSubmenuEl.remove();
      activeSubmenuEl = null;
    }
    for (const prevBtn of activeMenuEl?.querySelectorAll?.('.menu-item[data-open="1"]') || []) {
      prevBtn.removeAttribute('data-open');
    }
    if (!subItems || subItems.length === 0) return;

    anchorBtn.setAttribute('data-open', '1');
    const subBox = document.createElement('div');
    subBox.className = 'submenu-box';
    subBox.addEventListener('contextmenu', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
    });

    for (const entry of subItems) {
      if (entry.type === 'sep') {
        const sep = document.createElement('div');
        sep.className = 'menu-sep';
        subBox.appendChild(sep);
        continue;
      }
      const btn = createMenuButton(entry, false);
      subBox.appendChild(btn);
    }

    rootWrap.appendChild(subBox);
    activeSubmenuEl = subBox;

    const ar = anchorBtn.getBoundingClientRect();
    const sr = subBox.getBoundingClientRect();
    const vw = window.innerWidth || 1024;
    const vh = window.innerHeight || 768;
    let left = ar.right + 4;
    if (left + sr.width > vw - 6) {
      left = Math.max(6, ar.left - sr.width - 4);
    }
    const top = Math.max(6, Math.min(ar.top - 4, vh - sr.height - 8));
    subBox.style.left = Math.round(left) + 'px';
    subBox.style.top = Math.round(top) + 'px';
  }

  function createMenuButton(item, isTopLevel = true) {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'menu-item';

    const iconWrap = document.createElement('span');
    iconWrap.className = 'menu-icon';
    if (item.icon) {
      iconWrap.appendChild(makeIcon(item.icon, 15));
    }
    btn.appendChild(iconWrap);

    const labelSpan = document.createElement('span');
    labelSpan.className = 'menu-label';
    labelSpan.textContent = item.label;
    btn.appendChild(labelSpan);

    if (item.hint) {
      const hintSpan = document.createElement('span');
      hintSpan.className = 'menu-hint';
      hintSpan.textContent = item.hint;
      btn.appendChild(hintSpan);
    }

    if (Array.isArray(item.submenu) && item.submenu.length > 0) {
      const chev = document.createElement('span');
      chev.className = 'menu-chevron';
      chev.appendChild(makeIcon('chevron', 14));
      btn.appendChild(chev);

      btn.addEventListener('mouseenter', () => openSubmenu(btn, item.submenu));
      btn.addEventListener('click', (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        openSubmenu(btn, item.submenu);
      });
    } else {
      if (isTopLevel) {
        btn.addEventListener('mouseenter', () => openSubmenu(btn, null));
      }
      btn.addEventListener('click', (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        closeMenu();
        if (typeof item.onClick === 'function') {
          void Promise.resolve(item.onClick()).catch(() => {});
        }
      });
    }

    return btn;
  }

  function buildMenuItems(ctx) {
    const items = [];
    const pushSep = () => {
      if (items.length > 0 && items[items.length - 1].type !== 'sep') {
        items.push({ type: 'sep' });
      }
    };

    if (ctx.file) {
      const f = ctx.file;
      items.push({
        type: 'header',
        icon: 'fileBadge',
        text: f.line > 0 ? f.basename + ':' + f.line : f.basename,
        title: f.path,
      });

      const revealLabel =
        liveCfg.platform === 'win32'
          ? '在资源管理器中显示'
          : liveCfg.platform === 'darwin'
            ? '在 Finder 中显示'
            : '打开所在目录';

      items.push({
        icon: 'folder',
        label: revealLabel,
        onClick: async () => {
          const res = await callDaemon('reveal_file', { path: f.raw || f.path });
          if (res?.message) showToast((res.ok ? '✓ ' : '') + res.message, !res.ok);
        },
      });

      items.push({
        icon: 'open',
        label: '用默认程序打开',
        onClick: async () => {
          const res = await callDaemon('open_default', { path: f.raw || f.path });
          if (res?.message) showToast((res.ok ? '✓ ' : '') + res.message, !res.ok);
        },
      });

      const openWithSub = [];
      for (const ed of liveCfg.editors || []) {
        openWithSub.push({
          icon: 'app',
          label: ed.label,
          hint: f.line > 0 && ed.supportsLine !== 'none' ? ':' + f.line : '',
          onClick: async () => {
            const res = await callDaemon('open_with', {
              path: f.raw || f.path,
              appId: ed.id,
              line: f.line || 0,
            });
            if (res?.message) showToast((res.ok ? '✓ ' : '') + res.message, !res.ok);
          },
        });
      }
      if (liveCfg.platform === 'win32') {
        openWithSub.push({
          icon: 'open',
          label: '选择其他程序…',
          onClick: async () => {
            const res = await callDaemon('open_with', {
              path: f.raw || f.path,
              appId: 'open_as_dialog',
            });
            if (res?.message) showToast((res.ok ? '✓ ' : '') + res.message, !res.ok);
          },
        });
      }
      if (liveCfg.terminalLabel) {
        if (openWithSub.length > 0) {
          openWithSub.push({ type: 'sep' });
        }
        openWithSub.push({
          icon: 'terminal',
          label: '在此处打开终端',
          hint: liveCfg.terminalLabel,
          onClick: async () => {
            const res = await callDaemon('open_terminal', { path: f.raw || f.path });
            if (res?.message) showToast((res.ok ? '✓ ' : '') + res.message, !res.ok);
          },
        });
      }

      if (openWithSub.length > 0) {
        items.push({
          icon: 'app',
          label: '打开方式',
          submenu: openWithSub,
        });
      }

      items.push({
        icon: 'copy',
        label: '复制路径',
        onClick: () => copyTextReliable(f.path, '✓ 已复制路径'),
      });

      if (f.line > 0) {
        items.push({
          icon: 'copy',
          label: '复制路径:行号',
          hint: ':' + f.line,
          onClick: () => copyTextReliable(f.path + ':' + f.line, '✓ 已复制路径与行号'),
        });
      }

      items.push({
        icon: 'copy',
        label: '复制文件名',
        onClick: () => copyTextReliable(f.basename, '✓ 已复制文件名'),
      });
    }

    if (ctx.editable) {
      pushSep();
      const edEl = ctx.editable.el;
      const readOnly = ctx.editable.readOnly;
      if (ctx.selectedText && !readOnly) {
        items.push({
          icon: 'cut',
          label: '剪切',
          onClick: async () => {
            await copyTextReliable(ctx.selectedText, '✓ 已剪切');
            edEl.focus();
            try {
              document.execCommand('delete');
            } catch {}
          },
        });
      }
      if (ctx.selectedText) {
        items.push({
          icon: 'copy',
          label: '复制',
          onClick: () => copyTextReliable(ctx.selectedText, '✓ 已复制选中文本'),
        });
      }
      if (!readOnly) {
        items.push({
          icon: 'paste',
          label: '粘贴',
          onClick: async () => {
            const clip = await readClipboardReliable();
            if (!clip) {
              showToast('剪贴板为空', true);
              return;
            }
            insertTextIntoEditable(edEl, clip, false);
          },
        });
      }
      items.push({
        icon: 'selectAll',
        label: '全选',
        onClick: () => {
          edEl.focus();
          if (typeof edEl.select === 'function') {
            edEl.select();
          } else {
            try {
              const range = document.createRange();
              range.selectNodeContents(edEl);
              const sel = window.getSelection();
              sel?.removeAllRanges();
              sel?.addRange(range);
            } catch {}
          }
        },
      });
      return items;
    }

    if (ctx.selectedText) {
      pushSep();
      items.push({
        icon: 'copy',
        label: '复制',
        onClick: () => copyTextReliable(ctx.selectedText, '✓ 已复制选中文本'),
      });
      items.push({
        icon: 'quote',
        label: '引用到输入框',
        onClick: () => quoteSelectionToComposer(ctx.selectedText),
      });
      if (!ctx.externalUrl) {
        const q = ctx.selectedText.trim().slice(0, 300);
        if (q) {
          items.push({
            icon: 'search',
            label: '网页搜索',
            onClick: () =>
              callDaemon('open_url', {
                url: 'https://www.google.com/search?q=' + encodeURIComponent(q),
              }),
          });
        }
      }
    }

    if (ctx.externalUrl) {
      pushSep();
      items.push({
        icon: 'open',
        label: '在浏览器中打开链接',
        onClick: () => callDaemon('open_url', { url: ctx.externalUrl }),
      });
      items.push({
        icon: 'copy',
        label: '复制链接地址',
        onClick: () => copyTextReliable(ctx.externalUrl, '✓ 已复制链接'),
      });
    }

    if (ctx.image) {
      pushSep();
      items.push({
        icon: 'copy',
        label: '复制图片',
        onClick: () => copyImageToClipboard(ctx.image),
      });
      if (ctx.image.isHttp) {
        items.push({
          icon: 'open',
          label: '在浏览器中打开图片',
          onClick: () => callDaemon('open_url', { url: ctx.image.src }),
        });
        items.push({
          icon: 'copy',
          label: '复制图片链接',
          onClick: () => copyTextReliable(ctx.image.src, '✓ 已复制图片链接'),
        });
      }
    }

    if (!ctx.selectedText) {
      if (ctx.codeBlockText) {
        pushSep();
        items.push({
          icon: 'code',
          label: '复制整段代码',
          onClick: () => copyTextReliable(ctx.codeBlockText, '✓ 已复制整段代码'),
        });
      } else if (ctx.inlineCodeText && !ctx.file) {
        pushSep();
        const preview =
          ctx.inlineCodeText.length > 18
            ? ctx.inlineCodeText.slice(0, 18) + '…'
            : ctx.inlineCodeText;
        items.push({
          icon: 'code',
          label: '复制代码片段',
          hint: preview,
          onClick: () => copyTextReliable(ctx.inlineCodeText, '✓ 已复制代码片段'),
        });
      }
    }

    if (items.length === 0 && ctx.paragraphText) {
      items.push({
        icon: 'copy',
        label: '复制当前段落',
        onClick: () => copyTextReliable(ctx.paragraphText, '✓ 已复制段落'),
      });
    }

    return items;
  }

  function renderMenu(items, clientX, clientY) {
    closeMenu();
    if (!items || items.length === 0) return false;
    ensureHostAttached();
    syncThemePolarity();

    const box = document.createElement('div');
    box.className = 'menu-box';
    box.setAttribute('role', 'menu');
    box.addEventListener('contextmenu', (ev) => {
      ev.preventDefault();
      ev.stopPropagation();
    });

    for (const item of items) {
      if (item.type === 'header') {
        const hdr = document.createElement('div');
        hdr.className = 'menu-header';
        if (item.title) hdr.title = item.title;
        if (item.icon) hdr.appendChild(makeIcon(item.icon, 13));
        const txt = document.createElement('span');
        txt.className = 'menu-header-text';
        txt.textContent = item.text;
        hdr.appendChild(txt);
        box.appendChild(hdr);
        continue;
      }
      if (item.type === 'sep') {
        const sep = document.createElement('div');
        sep.className = 'menu-sep';
        box.appendChild(sep);
        continue;
      }
      box.appendChild(createMenuButton(item, true));
    }

    rootWrap.appendChild(box);
    activeMenuEl = box;
    positionBoxWithinViewport(box, clientX, clientY);
    return true;
  }

  // --- Event Listeners ---
  function onContextMenuCapture(e) {
    if (
      e.target === hostEl ||
      (typeof e.composedPath === 'function' && e.composedPath().includes(hostEl))
    ) {
      e.preventDefault();
      e.stopImmediatePropagation();
      return;
    }

    if (shouldPassThroughToHost(e)) {
      closeMenu();
      return;
    }

    const target = e.target instanceof Element ? e.target : null;
    const editable = resolveEditableTarget(target);
    const selectedText = readActiveSelectionText(editable);
    const file = resolveFileFromDomAndReact(target, selectedText);
    const externalUrl = resolveExternalUrl(target, selectedText);
    const image = resolveImageInfo(target);

    const preEl = target?.closest?.('pre');
    const codeInPre = preEl ? preEl.querySelector('code') || preEl : null;
    const codeBlockText = codeInPre
      ? String(codeInPre.innerText || codeInPre.textContent || '').replace(/\n$/, '')
      : '';

    const inlineCodeEl = !preEl ? target?.closest?.('code') : null;
    const inlineCodeText = inlineCodeEl ? String(inlineCodeEl.textContent || '').trim() : '';

    const paraEl = target?.closest?.('p, li, blockquote, h1, h2, h3, h4, td, th');
    const paragraphText = paraEl ? String(paraEl.innerText || paraEl.textContent || '').trim() : '';

    const items = buildMenuItems({
      file,
      editable,
      selectedText,
      externalUrl,
      image,
      codeBlockText,
      inlineCodeText,
      paragraphText,
    });

    if (items.length === 0) {
      closeMenu();
      return;
    }

    e.preventDefault();
    e.stopPropagation();
    e.stopImmediatePropagation();
    renderMenu(items, e.clientX, e.clientY);
  }

  function onPointerDownCapture(e) {
    if (!activeMenuEl) return;
    if (
      e.target === hostEl ||
      (typeof e.composedPath === 'function' && e.composedPath().includes(hostEl))
    ) {
      return;
    }
    closeMenu();
  }

  function getFocusableMenuButtons(containerEl) {
    if (!containerEl || typeof containerEl.querySelectorAll !== 'function') return [];
    return Array.from(containerEl.querySelectorAll('.menu-item'));
  }

  function onKeyDownCapture(e) {
    if (!activeMenuEl) return;

    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeMenu();
      return;
    }

    const activeBox = activeSubmenuEl || activeMenuEl;
    const btns = getFocusableMenuButtons(activeBox);
    if (btns.length === 0) return;
    const focused = shadow.activeElement;
    const curIdx = btns.indexOf(focused);

    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      e.stopPropagation();
      const delta = e.key === 'ArrowDown' ? 1 : -1;
      const nextIdx = curIdx < 0 ? (delta > 0 ? 0 : btns.length - 1) : (curIdx + delta + btns.length) % btns.length;
      btns[nextIdx]?.focus?.();
      return;
    }

    if (e.key === 'ArrowRight' && curIdx >= 0) {
      const btn = btns[curIdx];
      if (btn?.querySelector?.('.menu-chevron')) {
        e.preventDefault();
        e.stopPropagation();
        btn.click();
        const subBtns = getFocusableMenuButtons(activeSubmenuEl);
        subBtns[0]?.focus?.();
      }
      return;
    }

    if (e.key === 'ArrowLeft' && activeSubmenuEl) {
      e.preventDefault();
      e.stopPropagation();
      const trigger = activeMenuEl.querySelector('.menu-item[data-open="1"]');
      activeSubmenuEl.remove();
      activeSubmenuEl = null;
      if (trigger) {
        trigger.removeAttribute('data-open');
        trigger.focus?.();
      }
      return;
    }

    if (e.key === 'Enter' && curIdx >= 0) {
      e.preventDefault();
      e.stopPropagation();
      btns[curIdx]?.click?.();
    }
  }

  function onWindowDismiss() {
    if (activeMenuEl) closeMenu();
  }

  window.addEventListener('contextmenu', onContextMenuCapture, true);
  window.addEventListener('pointerdown', onPointerDownCapture, true);
  window.addEventListener('keydown', onKeyDownCapture, true);
  window.addEventListener('blur', onWindowDismiss);
  window.addEventListener('resize', onWindowDismiss);
  window.addEventListener('scroll', onWindowDismiss, true);

  function dispose() {
    closeMenu();
    if (toastTimer) clearTimeout(toastTimer);
    window.removeEventListener('contextmenu', onContextMenuCapture, true);
    window.removeEventListener('pointerdown', onPointerDownCapture, true);
    window.removeEventListener('keydown', onKeyDownCapture, true);
    window.removeEventListener('blur', onWindowDismiss);
    window.removeEventListener('resize', onWindowDismiss);
    window.removeEventListener('scroll', onWindowDismiss, true);
    for (const [, w] of rpcWaiters) {
      clearTimeout(w.timeout);
      w.resolve({ ok: false, message: '插件已卸载' });
    }
    rpcWaiters.clear();
    rpcQueue.length = 0;
    hostEl.remove();
    if (window[GLOBAL_KEY] === api) {
      delete window[GLOBAL_KEY];
    }
  }

  const api = {
    version: CFG.version,
    updateConfig(nextCfg) {
      liveCfg = { ...liveCfg, ...nextCfg };
    },
    drainQueue() {
      if (rpcQueue.length === 0) return [];
      return rpcQueue.splice(0, rpcQueue.length);
    },
    deliverResponses(list) {
      if (!Array.isArray(list)) return 0;
      let count = 0;
      for (const item of list) {
        const w = rpcWaiters.get(item?.id);
        if (!w) continue;
        rpcWaiters.delete(item.id);
        clearTimeout(w.timeout);
        w.resolve(item.result || { ok: false });
        count += 1;
      }
      return count;
    },
    dispose,
  };

  window[GLOBAL_KEY] = api;
  return { status: 'mounted', pendingRpc: [] };
}
