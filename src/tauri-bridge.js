// =====================================================
// 发票酱国产化离线独立版 — Tauri IPC 兼容桥接层
// =====================================================
// 仅在独立桌面服务模式（ticketchan-kylin）下由本地服务端注入。
// 100% 模拟 window.__TAURI_INTERNALS__（invoke / transformCallback /
// plugin:event|listen / plugin:dialog|open / plugin:dialog|save）
// 以及桌面拖拽上传，使原版全部前端逻辑零侵入运行于银河麒麟 V10 SP1 桌面浏览器窗口。

(function () {
  if (window.__TAURI_INTERNALS__) return;

  // 老旧 WebKitGTK（如 UOS 1043 的 WebKit 2.24/2.26）基础方法兜底
  if (!Array.prototype.flat) {
    Array.prototype.flat = function (depth) {
      var d = depth === undefined ? 1 : Number(depth);
      var out = [];
      (function flatten(arr, cur) {
        for (var i = 0; i < arr.length; i++) {
          if (Array.isArray(arr[i]) && cur > 0) flatten(arr[i], cur - 1);
          else out.push(arr[i]);
        }
      })(this, d);
      return out;
    };
  }
  if (!Array.prototype.flatMap) {
    Array.prototype.flatMap = function (fn, thisArg) {
      return this.map(fn, thisArg).flat(1);
    };
  }

  var TOKEN = window.__TICKETCHAN_TOKEN__ || '';
  if (TOKEN) {
    try { sessionStorage.setItem('ticketchan_session_token', TOKEN); } catch (e) {}
    // 清理地址栏中的一次性 token 参数，避免截屏泄露
    try {
      if (window.location.search.indexOf('token=') >= 0 && window.history && window.history.replaceState) {
        window.history.replaceState({}, document.title, window.location.pathname);
      }
    } catch (e) {}
  } else {
    try { TOKEN = sessionStorage.getItem('ticketchan_session_token') || ''; } catch (e) {}
  }

  // ---- 回调与 SSE 事件分发 ----
  var _cbSeq = 1;
  var _callbacks = Object.create(null);
  var _eventListeners = Object.create(null); // eventName -> [{ id, handlerId }]
  var _eventSeq = 1;
  var _exportsDir = '';
  var _pendingBrowserDownloads = Object.create(null); // destPath -> true

  function connectSse() {
    try {
      var es = new EventSource('/api/events?token=' + encodeURIComponent(TOKEN));
      es.onmessage = function (ev) {
        if (!ev.data) return;
        try {
          var msg = JSON.parse(ev.data);
          var list = _eventListeners[msg.event];
          if (!list || !list.length) return;
          for (var i = 0; i < list.length; i++) {
            var fn = _callbacks[list[i].handlerId];
            if (typeof fn === 'function') {
              try { fn({ event: msg.event, payload: msg.payload }); } catch (e) {}
            }
          }
        } catch (e) {}
      };
      es.onerror = function () {
        // 浏览器内置 EventSource 会自动重连，无需手动重建
      };
      window.__TICKETCHAN_SSE__ = es;
    } catch (e) {
      console.warn('[Bridge] SSE init failed:', e);
    }
  }
  connectSse();

  async function apiInvoke(cmd, args) {
    var resp = await fetch('/api/invoke', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-TicketChan-Token': TOKEN
      },
      body: JSON.stringify({ cmd: cmd, args: args || {} })
    });
    if (!resp.ok) {
      throw new Error('本地服务请求失败 (HTTP ' + resp.status + ')');
    }
    var json = await resp.json();
    if (!json.ok) {
      throw json.error || '命令执行失败';
    }
    return json.data;
  }

  async function uploadSingleFile(file) {
    var url = '/api/upload?filename=' + encodeURIComponent(file.name || 'invoice.bin');
    var resp = await fetch(url, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/octet-stream',
        'X-TicketChan-Token': TOKEN
      },
      body: file
    });
    if (!resp.ok) {
      throw new Error('上传本地缓存失败 (HTTP ' + resp.status + ')');
    }
    var json = await resp.json();
    if (!json.ok) throw new Error(json.error || '上传失败');
    return json.path;
  }

  // 无原生 zenity/kdialog 时的浏览器文件选择兜底
  function pickFilesViaBrowser(options) {
    return new Promise(function (resolve) {
      var input = document.createElement('input');
      input.type = 'file';
      input.multiple = !!(options && options.multiple);
      var exts = [];
      if (options && Array.isArray(options.filters)) {
        options.filters.forEach(function (f) {
          if (f && Array.isArray(f.extensions)) {
            f.extensions.forEach(function (ext) { exts.push('.' + ext.replace(/^\./, '')); });
          }
        });
      }
      if (exts.length) input.accept = exts.join(',');
      input.style.display = 'none';
      document.body.appendChild(input);

      var settled = false;
      function finish(val) {
        if (settled) return;
        settled = true;
        try { document.body.removeChild(input); } catch (e) {}
        resolve(val);
      }
      input.onchange = async function () {
        var files = input.files ? Array.prototype.slice.call(input.files) : [];
        if (!files.length) { finish(null); return; }
        try {
          var paths = [];
          for (var i = 0; i < files.length; i++) {
            paths.push(await uploadSingleFile(files[i]));
          }
          finish(input.multiple ? paths : paths[0]);
        } catch (err) {
          console.error('[Bridge] browser upload fallback failed:', err);
          finish(null);
        }
      };
      // 用户取消选择框的兜底监听
      var onFocus = function () {
        window.removeEventListener('focus', onFocus);
        setTimeout(function () {
          if (!settled && (!input.files || !input.files.length)) finish(null);
        }, 400);
      };
      window.addEventListener('focus', onFocus);
      input.click();
    });
  }

  function triggerBrowserDownload(filePath) {
    var a = document.createElement('a');
    a.href = '/api/download?path=' + encodeURIComponent(filePath) + '&token=' + encodeURIComponent(TOKEN);
    a.download = filePath.split(/[\\/]/).pop() || 'download';
    a.style.display = 'none';
    document.body.appendChild(a);
    a.click();
    setTimeout(function () { try { document.body.removeChild(a); } catch (e) {} }, 1000);
  }

  window.__TAURI_INTERNALS__ = {
    isStandaloneBridge: true,
    transformCallback: function (callback, once) {
      var id = _cbSeq++;
      _callbacks[id] = function (payload) {
        if (once) delete _callbacks[id];
        if (typeof callback === 'function') callback(payload);
      };
      return id;
    },
    invoke: async function (cmd, args) {
      args = args || {};

      // 本地处理事件订阅/退订
      if (cmd === 'plugin:event|listen') {
        var evName = args.event;
        var handlerId = args.handler;
        var eventId = _eventSeq++;
        if (!_eventListeners[evName]) _eventListeners[evName] = [];
        _eventListeners[evName].push({ id: eventId, handlerId: handlerId });
        return eventId;
      }
      if (cmd === 'plugin:event|unlisten') {
        var list = _eventListeners[args.event];
        if (list) {
          _eventListeners[args.event] = list.filter(function (item) {
            return item.id !== args.eventId;
          });
        }
        return null;
      }

      // 打开文件/目录对话框：优先原生 zenity/kdialog，失败回退浏览器文件选择
      if (cmd === 'plugin:dialog|open') {
        try {
          return await apiInvoke(cmd, args);
        } catch (err) {
          if (String(err).indexOf('NO_NATIVE_DIALOG') >= 0) {
            var opts = args.options || {};
            if (opts.directory) {
              var dir = window.prompt('请输入保存目录的完整路径（如 /home/kylin/下载）：', '');
              return dir ? dir.trim() : null;
            }
            return await pickFilesViaBrowser(opts);
          }
          throw err;
        }
      }

      // 保存文件对话框：优先原生 zenity/kdialog，失败回退会话导出目录 + 浏览器下载
      if (cmd === 'plugin:dialog|save') {
        try {
          return await apiInvoke(cmd, args);
        } catch (err) {
          if (String(err).indexOf('NO_NATIVE_DIALOG') >= 0) {
            if (!_exportsDir) {
              try {
                var cfg = await apiInvoke('get_config', {});
                if (cfg && cfg.exportsDir) _exportsDir = cfg.exportsDir;
              } catch (e) {}
            }
            var defaultPath = (args.options && args.options.defaultPath) || 'output.pdf';
            var baseName = defaultPath.split(/[\\/]/).pop() || 'output.pdf';
            var sep = (_exportsDir.indexOf('\\') >= 0 && _exportsDir.indexOf('/') < 0) ? '\\' : '/';
            var stagedSave = _exportsDir ? (_exportsDir + sep + baseName) : baseName;
            _pendingBrowserDownloads[stagedSave] = true;
            return stagedSave;
          }
          throw err;
        }
      }

      var data = await apiInvoke(cmd, args);

      if (cmd === 'get_config' && data && data.exportsDir) {
        _exportsDir = data.exportsDir;
      }

      // 当使用无对话框回退路径写入完成后，自动触发浏览器下载
      if (cmd === 'copy_file' && args.destPath && _pendingBrowserDownloads[args.destPath]) {
        delete _pendingBrowserDownloads[args.destPath];
        triggerBrowserDownload(args.destPath);
      } else if (cmd === 'write_text_file' && args.path && _pendingBrowserDownloads[args.path]) {
        delete _pendingBrowserDownloads[args.path];
        triggerBrowserDownload(args.path);
      }

      return data;
    }
  };

  // ---- 桌面拖放文件桥接（浏览器拖放 File → 本地 127.0.0.1 瞬时落盘 → _tauriFileDrop）----
  var ALLOWED_EXTS = {
    pdf: 1, jpg: 1, jpeg: 1, png: 1, bmp: 1, webp: 1, tiff: 1, tif: 1, ofd: 1, xml: 1
  };
  document.addEventListener('dragover', function (e) {
    if (e.dataTransfer && e.dataTransfer.types && Array.prototype.indexOf.call(e.dataTransfer.types, 'Files') >= 0) {
      e.preventDefault();
    }
  }, true);
  document.addEventListener('drop', async function (e) {
    var files = e.dataTransfer && e.dataTransfer.files ? Array.prototype.slice.call(e.dataTransfer.files) : [];
    if (!files.length) return;
    // 只拦截外部文件拖入（内部槽位/列表拖拽没有 dataTransfer.files）
    e.preventDefault();
    e.stopImmediatePropagation();
    if (typeof window._tauriDragHover === 'function') window._tauriDragHover(false);

    var validFiles = files.filter(function (f) {
      var m = (f.name || '').match(/\.([^.]+)$/);
      return m && ALLOWED_EXTS[m[1].toLowerCase()];
    });
    if (!validFiles.length) return;

    try {
      var paths = [];
      for (var i = 0; i < validFiles.length; i++) {
        paths.push(await uploadSingleFile(validFiles[i]));
      }
      if (typeof window._tauriFileDrop === 'function') {
        window._tauriFileDrop(paths);
      }
    } catch (err) {
      console.error('[Bridge] drag-drop upload failed:', err);
      if (typeof window.toast === 'function') {
        window.toast('拖入文件加载失败: ' + String(err));
      }
    }
  }, true);
})();
