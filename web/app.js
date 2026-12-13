(() => {
  'use strict';

  const state = {
    projects: [],
    currentId: null,
    loading: false,
    dragDepth: 0,
    lastFrameUrl: null,
  };

  const $ = (id) => document.getElementById(id);
  const el = {
    openButton: $('openButton'),
    topOpenButton: $('topOpenButton'),
    fileInput: $('fileInput'),
    library: $('library'),
    libraryEmpty: $('libraryEmpty'),
    fileCount: $('fileCount'),
    title: $('title'),
    subtitle: $('subtitle'),
    viewControls: $('viewControls'),
    trackSelect: $('trackSelect'),
    voiceSelect: $('voiceSelect'),
    staffSelect: $('staffSelect'),
    reloadButton: $('reloadButton'),
    popoutLink: $('popoutLink'),
    welcome: $('welcome'),
    dropZone: $('dropZone'),
    playerFrame: $('playerFrame'),
    loading: $('loading'),
    loadingTitle: $('loadingTitle'),
    loadingDetail: $('loadingDetail'),
    errorPanel: $('errorPanel'),
    errorText: $('errorText'),
    errorClose: $('errorClose'),
    statusLeft: $('statusLeft'),
    statusRight: $('statusRight'),
    dropOverlay: $('dropOverlay'),
    sidebar: $('sidebar'),
    sidebarToggle: $('sidebarToggle'),
    aboutButton: $('aboutButton'),
    aboutDialog: $('aboutDialog'),
    toast: $('toast'),
  };

  let toastTimer = 0;
  function toast(message, kind) {
    clearTimeout(toastTimer);
    el.toast.textContent = message;
    el.toast.className = 'toast show' + (kind === 'error' ? ' error' : '');
    toastTimer = setTimeout(() => { el.toast.className = 'toast'; }, 3400);
  }

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return '';
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(0) + ' KB';
    return (bytes / 1024 / 1024).toFixed(1) + ' MB';
  }

  function currentProject() {
    return state.projects.find((p) => p.id === state.currentId) || null;
  }

  function setStatus(project) {
    if (!project) {
      el.statusLeft.textContent = 'GP Studio · Rust GPIF engine';
      el.statusRight.textContent = '等待文件';
      return;
    }
    el.statusLeft.textContent = project.format + ' · ' + project.bars + ' 小节 · ' +
      project.tracks.length + ' 轨 · ' + project.pages + ' 页';
    el.statusRight.textContent = project.stops + ' 个播放拍位 · 本地文件';
  }

  function setHeader(project) {
    if (!project) {
      el.title.textContent = '未打开文件';
      el.subtitle.textContent = '选择一个 Guitar Pro 文件开始';
      el.viewControls.hidden = true;
      return;
    }
    el.title.textContent = project.title || project.name;
    const artist = project.artist ? project.artist + ' · ' : '';
    el.subtitle.textContent = artist + project.format + ' · ' + project.tracks.length + ' 轨 · ' +
      project.bars + ' 小节 · ' + project.pages + ' 页';
    el.viewControls.hidden = false;
    setStatus(project);
  }

  function renderLibrary() {
    el.library.textContent = '';
    el.fileCount.textContent = String(state.projects.length);
    el.libraryEmpty.hidden = state.projects.length > 0;

    state.projects.forEach((project) => {
      const item = document.createElement('button');
      item.type = 'button';
      item.className = 'lib-item' + (project.id === state.currentId ? ' active' : '');
      item.title = project.name;
      item.addEventListener('click', () => selectProject(project.id));

      const name = document.createElement('span');
      name.className = 'lib-name';
      name.textContent = project.title || project.name;

      const meta = document.createElement('span');
      meta.className = 'lib-meta';
      const badge = document.createElement('span');
      badge.className = 'lib-format';
      badge.textContent = project.format;
      const bars = document.createElement('span');
      bars.textContent = project.bars + ' 小节';
      meta.append(badge, bars);

      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'lib-remove';
      remove.title = '从文件库移除';
      remove.textContent = '×';
      remove.addEventListener('click', (ev) => {
        ev.stopPropagation();
        removeProject(project.id);
      });

      item.append(name, meta, remove);
      el.library.append(item);
    });
  }

  function populateSelectors(project) {
    el.trackSelect.textContent = '';
    project.tracks.forEach((name, index) => {
      const option = document.createElement('option');
      option.value = String(index);
      option.textContent = (index + 1) + '. ' + name;
      el.trackSelect.append(option);
    });
    el.trackSelect.value = '0';
    el.voiceSelect.value = '0';
    el.staffSelect.value = 'auto';
  }

  function viewUrl(project) {
    const track = encodeURIComponent(el.trackSelect.value || '0');
    const voice = encodeURIComponent(el.voiceSelect.value || '0');
    const staff = encodeURIComponent(el.staffSelect.value || 'auto');
    return '/view/' + encodeURIComponent(project.id) + '?track=' + track +
      '&voice=' + voice + '&staff=' + staff + '&v=' + Date.now();
  }

  function setFrame(project) {
    state.lastFrameUrl = viewUrl(project);
    el.playerFrame.src = state.lastFrameUrl;
    el.popoutLink.href = state.lastFrameUrl;
    el.playerFrame.hidden = false;
    el.welcome.hidden = true;
    el.errorPanel.hidden = true;
    el.loading.hidden = false;
    el.loadingTitle.textContent = '正在生成乐谱页面…';
    el.loadingDetail.textContent = project.name;
  }

  function selectProject(id) {
    const project = state.projects.find((p) => p.id === id);
    if (!project) return;
    state.currentId = id;
    try { localStorage.setItem('gp-studio:last', id); } catch (e) {}
    el.errorPanel.hidden = true;
    setHeader(project);
    populateSelectors(project);
    renderLibrary();
    setFrame(project);
    if (window.matchMedia('(max-width: 760px)').matches) {
      el.sidebar.classList.remove('open');
    }
  }

  function clearCurrent() {
    state.currentId = null;
    state.lastFrameUrl = null;
    el.playerFrame.hidden = true;
    el.playerFrame.removeAttribute('src');
    el.welcome.hidden = false;
    el.errorPanel.hidden = true;
    el.loading.hidden = true;
    el.viewControls.hidden = true;
    setHeader(null);
    setStatus(null);
    renderLibrary();
  }

  async function removeProject(id) {
    try {
      await fetch('/api/project/' + encodeURIComponent(id), { method: 'DELETE' });
    } catch (e) {}
    state.projects = state.projects.filter((p) => p.id !== id);
    if (state.currentId === id) {
      if (state.projects.length) selectProject(state.projects[0].id);
      else clearCurrent();
    } else {
      renderLibrary();
    }
    toast('已从文件库移除');
  }

  async function readJson(response) {
    let data = null;
    try { data = await response.json(); } catch (e) {}
    if (!response.ok) {
      const message = data && data.error ? data.error : ('HTTP ' + response.status);
      throw new Error(message);
    }
    return data;
  }

  function showError(message) {
    el.loading.hidden = true;
    el.errorPanel.hidden = false;
    el.errorText.textContent = message;
  }

  async function openFile(file) {
    if (!file || state.loading) return;
    const lower = file.name.toLowerCase();
    if (!/\.(gp|gpx|gpif)$/.test(lower)) {
      showError('不支持这个扩展名。请选择 .gp、.gpx 或 .gpif 文件。');
      return;
    }
    if (file.size > 64 * 1024 * 1024) {
      showError('文件超过 64 MB，无法打开。');
      return;
    }
    state.loading = true;
    el.errorPanel.hidden = true;
    el.welcome.hidden = true;
    el.playerFrame.hidden = true;
    el.loading.hidden = false;
    el.loadingTitle.textContent = '正在解析乐谱…';
    el.loadingDetail.textContent = file.name + ' · ' + formatBytes(file.size);
    try {
      const response = await fetch('/api/open?name=' + encodeURIComponent(file.name), {
        method: 'POST',
        headers: { 'Content-Type': 'application/octet-stream' },
        body: file,
      });
      const data = await readJson(response);
      const project = data.project;
      state.projects = state.projects.filter((p) => p.id !== project.id);
      state.projects.unshift(project);
      state.loading = false;
      selectProject(project.id);
      toast('已打开 ' + (project.title || project.name));
    } catch (error) {
      state.loading = false;
      showError(error.message || String(error));
    }
  }

  async function loadProjects() {
    try {
      const response = await fetch('/api/projects', { cache: 'no-store' });
      const data = await readJson(response);
      state.projects = data.projects || [];
      renderLibrary();

      const query = new URLSearchParams(location.search);
      const wanted = query.get('project');
      let last = null;
      try { last = localStorage.getItem('gp-studio:last'); } catch (e) {}
      const initial = state.projects.find((p) => p.id === wanted) ||
        state.projects.find((p) => p.id === last) || state.projects[0];
      if (initial) selectProject(initial.id);
      else clearCurrent();
    } catch (error) {
      showError('无法连接本地服务：' + (error.message || error));
    }
  }

  function openPicker() {
    el.fileInput.value = '';
    el.fileInput.click();
  }

  el.openButton.addEventListener('click', openPicker);
  el.topOpenButton.addEventListener('click', openPicker);
  el.dropZone.addEventListener('click', openPicker);
  el.dropZone.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); openPicker(); }
  });
  el.fileInput.addEventListener('change', () => {
    const file = el.fileInput.files && el.fileInput.files[0];
    if (file) openFile(file);
  });

  el.trackSelect.addEventListener('change', () => {
    const project = currentProject();
    if (project) setFrame(project);
  });
  el.voiceSelect.addEventListener('change', () => {
    const project = currentProject();
    if (project) setFrame(project);
  });
  el.staffSelect.addEventListener('change', () => {
    const project = currentProject();
    if (project) setFrame(project);
  });
  el.reloadButton.addEventListener('click', () => {
    const project = currentProject();
    if (project) setFrame(project);
  });

  function decoratePlayer() {
    try {
      const doc = el.playerFrame.contentDocument;
      if (!doc || !doc.head) return;
      const bodyText = (doc.body && doc.body.innerText || '').trim();
      if (bodyText.startsWith('{') && bodyText.indexOf('"error"') >= 0) {
        try {
          const data = JSON.parse(bodyText);
          if (data && data.error) { showError(data.error); return; }
        } catch (e) {}
      }
      let style = doc.getElementById('gp-studio-embed');
      if (!style) {
        style = doc.createElement('style');
        style.id = 'gp-studio-embed';
        doc.head.append(style);
      }
      style.textContent = [
        'header { padding: 6px 10px !important; gap: 8px !important; }',
        'header h1, header .sub { display: none !important; }',
        'header button { padding: 5px 8px !important; font-size: 12px !important; }',
        'header select { font-size: 11px !important; }',
        'header .spacer { flex: 1 1 0 !important; }',
        'body { background: #16181d !important; }'
      ].join('\n');
    } catch (e) {}
  }

  el.playerFrame.addEventListener('load', () => {
    if (!el.playerFrame.hidden) {
      decoratePlayer();
      el.loading.hidden = true;
    }
  });

  el.errorClose.addEventListener('click', () => {
    el.errorPanel.hidden = true;
    if (state.projects.length) selectProject(state.projects[0].id);
    else clearCurrent();
  });

  el.aboutButton.addEventListener('click', () => {
    if (typeof el.aboutDialog.showModal === 'function') el.aboutDialog.showModal();
  });

  el.sidebarToggle.addEventListener('click', () => el.sidebar.classList.toggle('open'));

  document.addEventListener('keydown', (ev) => {
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'o') {
      ev.preventDefault();
      openPicker();
    } else if (ev.key === 'Escape') {
      el.sidebar.classList.remove('open');
    }
  });

  // Drag and drop on the whole window.
  window.addEventListener('dragenter', (ev) => {
    if (!ev.dataTransfer || !Array.from(ev.dataTransfer.types).includes('Files')) return;
    ev.preventDefault();
    state.dragDepth += 1;
    el.dropOverlay.classList.add('show');
  });
  window.addEventListener('dragover', (ev) => {
    if (ev.dataTransfer && Array.from(ev.dataTransfer.types).includes('Files')) {
      ev.preventDefault();
      ev.dataTransfer.dropEffect = 'copy';
    }
  });
  window.addEventListener('dragleave', (ev) => {
    ev.preventDefault();
    state.dragDepth = Math.max(0, state.dragDepth - 1);
    if (state.dragDepth === 0) el.dropOverlay.classList.remove('show');
  });
  window.addEventListener('drop', (ev) => {
    ev.preventDefault();
    state.dragDepth = 0;
    el.dropOverlay.classList.remove('show');
    const file = ev.dataTransfer && ev.dataTransfer.files && ev.dataTransfer.files[0];
    if (file) openFile(file);
  });

  window.addEventListener('message', (ev) => {
    if (ev.data && ev.data.type === 'gp-studio:error' && typeof ev.data.message === 'string') {
      showError(ev.data.message);
    }
  });

  loadProjects();
})();
