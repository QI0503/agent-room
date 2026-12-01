// Agent Room iOS 外壳注入的脚本（specs/ios-app/design.md）。
// 在页面自己的脚本之前跑（documentStart），只在主框架。外壳在加载前替换掉三个占位符。
(() => {
  'use strict';
  const handler = window.webkit?.messageHandlers?.agentRoom;
  if (handler === undefined || window.__agentRoomNative !== undefined) return;

  const VERSION = __AGENT_ROOM_VERSION__;
  const DEBUG = __AGENT_ROOM_DEBUG__;
  let permission = __AGENT_ROOM_PERMISSION__;

  const post = (message) => {
    try {
      return Promise.resolve(handler.postMessage(message));
    } catch (error) {
      return Promise.reject(error);
    }
  };
  const quietly = (promise) => {
    promise.catch(() => undefined);
  };
  const normalizePermission = (value) =>
    value === 'granted' || value === 'denied' ? value : 'default';

  // ---- 通知：WKWebView 里没有 Notification，照浏览器的样子补一个，交给系统通知。 ----
  const shown = new Map();
  let serial = 0;

  const fire = (notification, name) => {
    const event = new Event(name);
    const property = notification[`on${name}`];
    if (typeof property === 'function') {
      try {
        property.call(notification, event);
      } catch (error) {
        queueMicrotask(() => {
          throw error;
        });
      }
    }
    notification.dispatchEvent(event);
  };

  class AgentRoomNotification extends EventTarget {
    static get permission() {
      return permission;
    }

    static get maxActions() {
      return 0;
    }

    static requestPermission(callback) {
      const answer = post({ type: 'notification.requestPermission' }).then(
        (value) => {
          permission = normalizePermission(value);
          return permission;
        },
        () => permission,
      );
      if (typeof callback === 'function') void answer.then(callback);
      return answer;
    }

    constructor(title, options = {}) {
      super();
      serial += 1;
      this.id = `n${Date.now().toString(36)}-${serial}`;
      this.title = String(title);
      this.body = options.body === undefined ? '' : String(options.body);
      this.tag = options.tag === undefined ? '' : String(options.tag);
      this.icon = options.icon === undefined ? '' : String(options.icon);
      this.data = options.data ?? null;
      this.onclick = null;
      this.onshow = null;
      this.onclose = null;
      this.onerror = null;
      if (permission !== 'granted') {
        queueMicrotask(() => fire(this, 'error'));
        return;
      }
      shown.set(this.id, this);
      if (shown.size > 100) shown.delete(shown.keys().next().value);
      post({
        type: 'notification.show',
        id: this.id,
        title: this.title,
        body: this.body,
        tag: this.tag,
      }).then(
        () => fire(this, 'show'),
        () => fire(this, 'error'),
      );
    }

    close() {
      if (!shown.delete(this.id)) return;
      quietly(post({ type: 'notification.close', id: this.id, tag: this.tag }));
      fire(this, 'close');
    }
  }

  Object.defineProperty(window, 'Notification', {
    configurable: true,
    writable: true,
    value: AgentRoomNotification,
  });

  // ---- 系统分享：没有 navigator.share 时补一个，交给系统分享面板。 ----
  if (typeof navigator.share !== 'function') {
    const MAX_FILES = 10;
    const MAX_BYTES = 25 * 1024 * 1024;
    const encodeFile = (file) =>
      new Promise((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => {
          const text = String(reader.result);
          resolve({
            name: String(file.name || 'file'),
            type: String(file.type || ''),
            data: text.slice(text.indexOf(',') + 1),
          });
        };
        reader.onerror = () => reject(reader.error);
        reader.readAsDataURL(file);
      });
    const shareable = (data) => {
      if (data === null || typeof data !== 'object') return false;
      const files = Array.isArray(data.files) ? data.files : [];
      if (files.length > MAX_FILES) return false;
      if (files.reduce((sum, file) => sum + (file?.size ?? 0), 0) > MAX_BYTES) return false;
      return Boolean(data.title || data.text || data.url || files.length > 0);
    };
    Object.defineProperty(navigator, 'canShare', {
      configurable: true,
      writable: true,
      value: (data) => shareable(data),
    });
    Object.defineProperty(navigator, 'share', {
      configurable: true,
      writable: true,
      value: async (data = {}) => {
        if (!shareable(data)) throw new TypeError('Nothing to share');
        const files = await Promise.all((data.files ?? []).map(encodeFile));
        const result = await post({
          type: 'share',
          title: data.title === undefined ? '' : String(data.title),
          text: data.text === undefined ? '' : String(data.text),
          url: data.url === undefined ? '' : String(new URL(String(data.url), location.href)),
          files,
        });
        if (result === 'shared') return;
        throw new DOMException('Share canceled', result === 'failed' ? 'DataError' : 'AbortError');
      },
    });
  }

  // ---- 页面最上面、最下面一行的底色：外壳拿它填状态栏和底部那条。 ----
  const canvas = document.createElement('canvas');
  canvas.width = 1;
  canvas.height = 1;
  let context = null;
  const rgba = (css) => {
    context ??= canvas.getContext('2d', { willReadFrequently: true });
    if (context === null || typeof css !== 'string' || css === '') return null;
    context.clearRect(0, 0, 1, 1);
    context.fillStyle = 'rgba(0, 0, 0, 0)';
    context.fillStyle = css;
    context.fillRect(0, 0, 1, 1);
    const pixel = context.getImageData(0, 0, 1, 1).data;
    return [pixel[0], pixel[1], pixel[2], pixel[3]];
  };
  const surfaceAt = (y) => {
    let element = document.elementFromPoint(window.innerWidth / 2, y);
    while (element !== null) {
      const color = rgba(getComputedStyle(element).backgroundColor);
      if (color !== null && color[3] >= 250) return color;
      element = element.parentElement;
    }
    return null;
  };
  let lastEdges = '';
  let sampling = false;
  const sample = () => {
    sampling = false;
    if (document.visibilityState !== 'visible' || document.body === null) return;
    const top = surfaceAt(1);
    const bottom = surfaceAt(Math.max(window.innerHeight - 2, 0));
    const key = JSON.stringify([top, bottom]);
    if (key === lastEdges) return;
    lastEdges = key;
    quietly(post({ type: 'edges', top, bottom }));
  };
  const scheduleSample = () => {
    if (sampling) return;
    sampling = true;
    requestAnimationFrame(sample);
  };
  for (const name of ['DOMContentLoaded', 'load', 'resize', 'popstate', 'pageshow']) {
    window.addEventListener(name, scheduleSample);
  }
  document.addEventListener('visibilitychange', scheduleSample);
  window.matchMedia?.('(prefers-color-scheme: dark)').addEventListener?.('change', scheduleSample);
  // 换页面、开关对话框、换配色的过渡都不发事件，隔一会儿看一眼（两次取点，很便宜）。
  window.setInterval(scheduleSample, 800);

  // ---- 调试版把页面的报错转给原生日志，模拟器里用 `log stream` 看得到。 ----
  if (DEBUG) {
    const describe = (value) => {
      if (value instanceof Error) return `${value.name}: ${value.message}`;
      if (typeof value === 'string') return value;
      try {
        return JSON.stringify(value);
      } catch {
        return String(value);
      }
    };
    const forward = (level, parts) => {
      quietly(post({ type: 'log', level, message: parts.map(describe).join(' ').slice(0, 2000) }));
    };
    for (const level of ['error', 'warn']) {
      const original = console[level].bind(console);
      console[level] = (...parts) => {
        forward(level, parts);
        original(...parts);
      };
    }
    window.addEventListener('error', (event) => {
      forward('error', [event.message, `${event.filename}:${event.lineno}`]);
    });
    window.addEventListener('unhandledrejection', (event) => {
      forward('error', ['unhandled rejection', event.reason]);
    });
  }

  // ---- 原生调回来的入口。 ----
  // `capabilities` 里有 `push` 时网页经 `postMessage({ type: 'push.register' })` 登记推送设备
  // （specs/ios-app/push.md 的“接口”），令牌变了外壳在页面上发 `agentroom:push-changed`。
  const native = Object.freeze({
    platform: 'ios',
    version: VERSION,
    capabilities: Object.freeze(['notifications', 'share', 'push']),
    notificationClicked(id) {
      const notification = shown.get(String(id));
      if (notification === undefined) return false;
      fire(notification, 'click');
      return true;
    },
    setNotificationPermission(value) {
      permission = normalizePermission(value);
    },
  });
  Object.defineProperty(window, '__agentRoomNative', {
    configurable: false,
    enumerable: false,
    writable: false,
    value: native,
  });
})();
