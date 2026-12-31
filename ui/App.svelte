<script>
  import { onMount, tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import FilterDialog from './FilterDialog.svelte';
  import SettingsDialog from './SettingsDialog.svelte';
  import IndexDialog from './IndexDialog.svelte';
  import SourceView from './SourceView.svelte';
  import {
    ArrowDown, ArrowUpRight, Check, ChevronDown, ChevronLeft, ChevronRight, Copy, File, FileArchive, FileCode, FileImage,
    FileSearch, FileSpreadsheet, FileText, Folder, FolderOpen, FolderPlus, HardDrive,
    ListFilter, Plus, RefreshCw, ScanText, Search, Settings, SlidersHorizontal, Trash2, TriangleAlert, X,
  } from 'lucide-svelte';

  const categories = [
    { id: null, title: '全部类型', icon: ListFilter },
    { id: 'document', title: '文档', icon: FileText },
    { id: 'code', title: '代码', icon: FileCode },
    { id: 'table', title: '表格', icon: FileSpreadsheet },
    { id: 'image', title: '图片', icon: FileImage },
    { id: 'archive', title: '压缩包', icon: FileArchive },
    { id: 'folder', title: '文件夹', icon: Folder },
    { id: 'other', title: '其他', icon: File },
  ];
  const modes = [
    { id: 'all', title: '全部' }, { id: 'name', title: '文件名与路径' }, { id: 'body', title: '正文' },
  ];
  const states = {
    pending: '等待正文索引', name: '支持文件名和路径检索', empty: '没有可搜索的正文',
    skipped: '已跳过正文', error: '正文解析失败', partial: '正文已部分索引', indexed: '正文已索引',
  };
  const ocrStates = {
    off: '', pending: '等待离线 OCR', indexed: '已完成 OCR', partial: 'OCR 已完成部分页面',
    empty: 'OCR 未发现文字', error: 'OCR 失败', unavailable: 'OCR 语言不可用', skipped: '已跳过 OCR', text: '',
  };
  const formatter = new Intl.NumberFormat('zh-CN');
  const dateFormatter = new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit' });

  let info = $state({ roots: [], files: 0, indexed: 0, pending: 0, ocr_pending: 0, revision: -1, current: '' });
  let query = $state('');
  let scope = $state(null);
  let category = $state(null);
  let mode = $state('all');
  let results = $state([]);
  let more = $state(false);
  let page = $state(0);
  let selected = $state(null);
  let preview = $state(null);
  let previewLoading = $state(false);
  let loading = $state(true);
  let adding = $state(false);
  let removing = $state(false);
  let removeTarget = $state(null);
  let message = $state('');
  let transient = $state('');
  let filterOpen = $state(false);
  let extensions = $state('');
  let from = $state('');
  let to = $state('');
  let sort = $state('relevance');
  let days = $state(null);
  let presets = $state([]);
  let matches = $state([]);
  let currentMatch = $state(0);
  let showMatches = $state(false);
  let matchesMore = $state(false);
  let matchVersion = 0;
  let shortcut = $state({ shortcut: '', active: false });
  let input;
  let removeDialog;
  let filterDialog;
  let settingsDialog;
  let indexDialog;
  let debounce;
  let transientTimer;
  let searchVersion = 0;
  let previewVersion = 0;
  let refreshing = false;

  const selectedRoot = $derived(info.roots.find((root) => root.id === scope));
  const categoryInfo = $derived(categories.find((entry) => entry.id === category));
  const currentTitle = $derived(selectedRoot?.name ?? '全部文件');
  const PreviewIcon = $derived(categories.find((entry) => entry.id === selected?.category)?.icon ?? File);
  const active = $derived(Boolean(info.current || info.pending || info.ocr_pending));
  const advanced = $derived(Boolean(extensions || from || to || days || sort !== 'relevance'));
  const selectedMatch = $derived(matches[currentMatch]);
  const sourceOffset = $derived(selectedMatch?.line_offset ?? closestLine(preview?.body ?? ''));

  function errorMessage(error) {
    return typeof error === 'string' ? error : error?.message ?? String(error);
  }

  function toast(value) {
    clearTimeout(transientTimer);
    transient = value;
    transientTimer = setTimeout(() => { transient = ''; }, 3200);
  }

  async function refresh(showErrors = false) {
    if (refreshing) return;
    refreshing = true;
    try {
      const next = await invoke('status');
      const changed = next.revision !== info.revision;
      info = next;
      if (scope !== null && !next.roots.some((root) => root.id === scope)) scope = null;
      if (changed && page === 0 && !debounce) await readResults(0, true);
    } catch (error) {
      if (showErrors) message = `读取索引失败 · ${errorMessage(error)}`;
    } finally {
      refreshing = false;
      loading = false;
    }
  }

  async function readResults(nextPage = 0, background = false) {
    const version = ++searchVersion;
    if (!background) loading = true;
    try {
      const response = await invoke('search', { request: {
        query, root_id: scope, category, mode, page: nextPage, sort,
        extensions: extensions.split(/[\s,，;；]+/).filter(Boolean),
        modified_from: days ? recentStart(days) : dateBoundary(from), modified_until: days ? null : dateBoundary(to, true),
      } });
      if (version !== searchVersion) return;
      const seen = new Set(results.map((hit) => hit.id));
      results = nextPage ? [...results, ...response.hits.filter((hit) => !seen.has(hit.id))] : response.hits;
      more = response.has_more;
      page = nextPage;
      message = '';
      if (selected) {
        const match = results.find((hit) => hit.id === selected.id);
        if (!match) select(null);
        else if (match.chunk_id !== selected.chunk_id || match.status !== selected.status || match.ocr_status !== selected.ocr_status) select(match);
        else selected = match;
        if (!background && match && nextPage===0) await loadMatches(match);
      }
    } catch (error) {
      if (version === searchVersion) message = `搜索失败 · ${errorMessage(error)}`;
    } finally {
      if (version === searchVersion) loading = false;
    }
  }

  function dateBoundary(value, nextDay = false) {
    if (!value) return null;
    const [year, month, day] = value.split('-').map(Number);
    const date = new Date(year, month - 1, day + (nextDay ? 1 : 0));
    return Number.isFinite(date.getTime()) ? date.getTime() : null;
  }

  function recentStart(days) {
    const now=new Date();
    return new Date(now.getFullYear(),now.getMonth(),now.getDate()-days+1).getTime();
  }

  function applyFilters(options) {
    scope = info.roots.some(root=>root.id===options.scope) ? options.scope : null;
    category = options.category ?? null;
    mode = options.mode ?? 'all';
    extensions = options.extensions;
    from = options.from;
    to = options.to;
    sort = options.sort;
    days = options.days ?? null;
    select(null);
    resetSearch();
  }

  async function loadPresets() {
    try { presets=await invoke('search_presets'); } catch(error) { toast(errorMessage(error)); }
  }

  async function savePreset(name,filters) {
    try { await invoke('save_preset',{name,filters}); await loadPresets(); toast('筛选已保存'); return true; }
    catch(error) { toast(errorMessage(error)); return false; }
  }

  async function deletePreset(id) {
    try { await invoke('delete_preset',{id}); await loadPresets(); }
    catch(error) { toast(errorMessage(error)); }
  }

  function searchSoon() {
    clearTimeout(debounce);
    searchVersion += 1;
    debounce = setTimeout(() => {
      debounce = undefined;
      readResults();
    }, 145);
  }

  function resetSearch() {
    clearTimeout(debounce);
    debounce = undefined;
    readResults();
  }

  function chooseScope(id) {
    scope = id;
    select(null);
    resetSearch();
  }

  async function select(hit) {
    selected = hit;
    matches=[]; currentMatch=0; matchesMore=false; showMatches=false; matchVersion++;
    if (hit && query.trim() && mode!=='name') loadMatches(hit);
    await loadPreview(hit,hit?.chunk_id);
  }

  async function loadPreview(hit,chunkId) {
    preview = null;
    const version = ++previewVersion;
    previewLoading = Boolean(hit);
    if (!hit) return;
    try {
      const value = await invoke('preview', { id: hit.id, chunkId });
      if (version === previewVersion) preview = value;
    } catch (error) {
      if (version === previewVersion) toast(errorMessage(error));
    } finally {
      if (version === previewVersion) previewLoading = false;
    }
  }

  async function loadMatches(hit, append=false) {
    const token=++matchVersion;
    if (!append) { matches=[]; currentMatch=0; matchesMore=false; }
    if (!query.trim() || mode==='name' || hit.category==='folder') return;
    try {
      const next=await invoke('file_matches',{id:hit.id,query,offset:append ? matches.length : 0});
      if (token!==matchVersion) return;
      matches=append ? [...matches,...next] : next;
      matchesMore=next.length===40;
      if (!append) currentMatch=Math.max(0,matches.findIndex(item=>item.id===hit.chunk_id));
    } catch(error) { if (token===matchVersion) toast(errorMessage(error)); }
  }

  async function chooseMatch(index) {
    if (index===matches.length && matchesMore) await loadMatches(selected,true);
    const item=matches[index];
    if (!item || !selected) return;
    currentMatch=index;
    loadPreview(selected,item.id);
  }

  async function copyFragment() {
    if (!preview?.body) return;
    try { await invoke('copy_fragment',{text:selectedMatch?.body || preview.body}); toast('片段已复制'); }
    catch(error) { toast(errorMessage(error)); }
  }

  async function addFolder() {
    if (adding) return;
    adding = true;
    try {
      if (await invoke('add_folder')) {
        await refresh(true);
        toast('已添加目录');
      }
    } catch (error) {
      toast(errorMessage(error));
    } finally {
      adding = false;
    }
  }

  async function confirmRemove(root) {
    removeTarget = root;
    await tick();
    removeDialog?.showModal();
  }

  async function removeFolder() {
    if (!removeTarget || removing) return;
    removing = true;
    try {
      const id = removeTarget.id;
      await invoke('remove_folder', { id });
      removeDialog.close();
      if (scope === id) chooseScope(null);
      if (selected?.root_id === id) select(null);
      await refresh(true);
      if (page > 0) resetSearch();
      toast('已移除目录');
    } catch (error) {
      toast(errorMessage(error));
    } finally {
      removing = false;
    }
  }

  async function rescan() {
    try {
      await invoke('rescan');
      toast('已开始刷新索引');
      if (page > 0) resetSearch();
      await refresh(true);
    } catch (error) {
      toast(errorMessage(error));
    }
  }

  async function openFile(hit, reveal = false) {
    try {
      await invoke('open_file', { id: hit.id, reveal });
    } catch (error) {
      toast(errorMessage(error));
    }
  }

  async function copyPath(hit) {
    try {
      await invoke('copy_path', { id: hit.id });
      toast('文件路径已复制');
    } catch (error) { toast(errorMessage(error)); }
  }

  function size(value) {
    if (value < 1024) return `${value} B`;
    if (value < 1024 ** 2) return `${(value / 1024).toFixed(1)} KB`;
    if (value < 1024 ** 3) return `${(value / 1024 ** 2).toFixed(1)} MB`;
    return `${(value / 1024 ** 3).toFixed(1)} GB`;
  }

  function parentPath(value) {
    return value.slice(0, Math.max(value.lastIndexOf('\\'), value.lastIndexOf('/')));
  }

  function highlights(value, phrase) {
    const words = phrase.trim().replace(/["＂“”「」]/g, '').split(/\s+/).filter(Boolean).slice(0, 12);
    if (!words.length) return [{ text: value, match: false }];
    const escaped = words.sort((a, b) => b.length - a.length).map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
    return value.split(new RegExp(`(${escaped.join('|')})`, 'iu')).map((text, index) => ({ text, match: index % 2 === 1 }));
  }

  function closestLine(body) {
    if (!query.trim()) return 0;
    const lines=body.split('\n');
    return Math.max(0,lines.findIndex(line=>highlights(line,query).some(item=>item.match)));
  }

  function focusSearch() {
    if (!document.querySelector('dialog[open]')) {
      input?.focus();
      input?.select();
    }
  }

  async function keydown(event) {
    if (event.isComposing || document.querySelector('dialog[open]')) return;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      focusSearch();
    }
    if (event.key === 'Escape' && !removeDialog?.open) {
      if (filterOpen) filterOpen = false;
      else if (selected) select(null);
    }
    if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.key.toLowerCase() === 'c' && selected) {
      event.preventDefault();
      copyPath(selected);
      return;
    }
    const row = event.target instanceof HTMLElement ? event.target.closest('.result-row') : null;
    if (event.target !== input && !row) return;
    if (event.key === 'Enter') {
      event.preventDefault();
      if (debounce) { clearTimeout(debounce); debounce = undefined; await readResults(); }
      const focused = row && results.find((result) => `file-${result.id}` === row.id);
      const result = focused || selected || results[0];
      if (result) openFile(result, event.ctrlKey || event.metaKey);
      return;
    }
    if (!results.length) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const current = results.findIndex((hit) => row ? row.id === `file-${hit.id}` : hit.id === selected?.id);
      const next = Math.max(0, Math.min(results.length - 1, current + (event.key === 'ArrowDown' ? 1 : -1)));
      select(results[next]);
      const target = document.getElementById(`file-${results[next].id}`);
      target?.scrollIntoView({ block: 'nearest' });
      if (row) target?.focus({ preventScroll: true });
    }
  }

  onMount(() => {
    refresh(true);
    invoke('shortcut_settings').then((settings) => { shortcut = settings; }).catch(() => {});
    const stopFocus = listen('focus-search', ({payload}) => {
      if (payload) { query=payload; resetSearch(); }
      focusSearch();
    });
    loadPresets();
    const stopShortcut = listen('shortcut-settings', ({ payload }) => { shortcut = payload; });
    const timer = setInterval(() => refresh(), 1150);
    return () => {
      clearInterval(timer);
      clearTimeout(debounce);
      clearTimeout(transientTimer);
      stopFocus.then((stop) => stop()).catch(() => {});
      stopShortcut.then((stop) => stop()).catch(() => {});
    };
  });
</script>

<svelte:window onkeydown={keydown} />

{#snippet marked(value)}
  {#each highlights(value, query) as part}
    {#if part.match}<mark>{part.text}</mark>{:else}{part.text}{/if}
  {/each}
{/snippet}

<div class="app-shell">
  <aside class="sidebar" aria-label="目录导航">
    <div class="brand"><span class="brand-icon"><FileSearch size={23} strokeWidth={1.8} /></span><strong>本地搜索</strong></div>

    <div class="side-main">
      <button class={['scope-button', { 'active-scope': scope === null }]} onclick={() => chooseScope(null)}>
        <HardDrive size={17} /><span>全部文件</span><small>{formatter.format(info.files)}</small>
      </button>

      <div class="side-caption"><span>搜索目录</span><button class="icon-button" title="添加目录" aria-label="添加目录" onclick={addFolder} disabled={adding}><Plus size={17} /></button></div>
      {#if info.roots.length}
        <div class="root-list">
          {#each info.roots as root (root.id)}
            <div class={['root-row', { 'active-scope': scope === root.id }]}>
              <button class="scope-button root-button" title={root.warning ? `${root.path}\n${root.warning}` : root.path} onclick={() => chooseScope(root.id)}>
                {#if root.warning}<TriangleAlert size={16} class="warning-icon" />{:else}<Folder size={17} />{/if}<span>{root.name}</span>
                {#if root.ocr_language}<ScanText size={13} aria-label="已开启 OCR" />{/if}
              </button>
              <button class="icon-button remove" title="移除目录" aria-label={`移除 ${root.name}`} onclick={() => confirmRemove(root)}><Trash2 size={14} /></button>
            </div>
          {/each}
        </div>
      {:else}
        <p class="no-roots">还没有添加目录</p>
      {/if}
      <button class="add-root" onclick={addFolder} disabled={adding}><FolderPlus size={17} /> {adding ? '正在选择…' : '添加目录'}</button>
    </div>

    <footer class="index-status">
      <div><span class={['status-dot', { pulse: active }]}></span><strong>{info.current || (info.pending ? '正在索引正文' : info.ocr_pending ? '正在识别图中文字' : info.roots.length ? '索引就绪' : '待添加目录')}</strong>
        <button class="icon-button" title="刷新索引" aria-label="刷新索引" onclick={rescan} disabled={!info.roots.length}><RefreshCw size={15} /></button>
      </div>
      <small>{info.pending ? `${formatter.format(info.pending)} 份正文待处理` : info.ocr_pending ? `${formatter.format(info.ocr_pending)} 份 OCR 待处理` : `${formatter.format(info.indexed)} 份正文已索引`}</small>
      <button class="text-button index-link" onclick={() => indexDialog.show(scope)}>索引管理</button>
    </footer>
  </aside>

  <main class="main">
    <header class="search-area">
      <div class="heading"><h1>搜索本地文件</h1><div class="heading-tools"><span class="offline"><span></span>本机索引</span><button class="icon-button" aria-label="设置" title="设置" onclick={() => settingsDialog.show()}><Settings size={18} /></button></div></div>
      <label class="search-box">
        <Search size={22} strokeWidth={1.8} />
        <input aria-label="搜索文件名、路径或正文" title="用引号括住短语可精确匹配" placeholder="搜索文件名、路径或正文…" bind:this={input} bind:value={query} oninput={searchSoon} maxlength="160" />
        {#if query}<button class="icon-button" aria-label="清空搜索" title="清空搜索" onclick={() => { query = ''; resetSearch(); input?.focus(); }}><X size={18} /></button>{:else}<kbd>Ctrl K</kbd>{/if}
      </label>
      <div class="toolbar">
        <div class="modes" aria-label="匹配范围">
          {#each modes as option (option.id)}
            <button class={{ 'mode-active': mode === option.id }} aria-pressed={mode === option.id} onclick={() => { mode = option.id; resetSearch(); }}>{option.title}</button>
          {/each}
        </div>
        <div class="toolbar-filters">
        <div class="filters">
          <button class="filter-button" aria-expanded={filterOpen} onclick={() => { filterOpen = !filterOpen; }}><ListFilter size={16} />{categoryInfo.title}<ChevronDown size={13} /></button>
          {#if filterOpen}
            <div class="filter-menu" aria-label="按文件类型过滤">
              {#each categories as entry (entry.title)}
                <button onclick={() => { category = entry.id; filterOpen = false; resetSearch(); }}><entry.icon size={16} /><span>{entry.title}</span>{#if category === entry.id}<Check size={14} />{/if}</button>
              {/each}
            </div>
          {/if}
        </div>
        <button class={['filter-button', { 'filter-active': advanced }]} onclick={() => { filterOpen = false; filterDialog.show({ scope, category, mode, extensions, from, to, sort, days }); }}><SlidersHorizontal size={16} />筛选与排序</button>
        </div>
      </div>
    </header>

    {#if presets.length}<nav class="preset-bar" aria-label="常用筛选">{#each presets as preset (preset.id)}<button class="preset-chip" onclick={() => applyFilters(preset.filters)}>{preset.name}</button>{/each}</nav>{/if}
    <div class={['workspace', { 'with-preview': selected }]}>
      <section class="results" aria-label="搜索结果" aria-busy={loading}>
        <div class="results-heading">
          <h2>{query.trim() ? '搜索结果' : sort === 'relevance' || sort === 'newest' ? '最近修改' : '文件列表'}</h2>
          {#if info.roots.length}<span>{currentTitle} <span class="separator">/</span> {formatter.format(results.length)}{more ? '+' : ''} 个{query.trim() ? '结果' : '文件'}</span>{/if}
        </div>
        {#if message}
          <div class="empty"><TriangleAlert size={29} /><h3>无法读取搜索结果</h3><p>{message}</p><button class="secondary" onclick={() => { refresh(true); resetSearch(); }}>重试</button></div>
        {:else if !results.length && loading}
          <div class="empty"><div class="loading-wheel"></div><p>正在读取索引…</p></div>
        {:else if !info.roots.length}
          <div class="empty first-run">
            <div class="empty-art"><span class="line one"></span><span class="line two"></span><span class="line three"></span><FolderOpen size={49} strokeWidth={1.35} /><span class="art-search"><Search size={22} strokeWidth={1.8} /></span></div>
            <h3>添加要搜索的目录</h3>
            <p>选择工作资料所在的文件夹。建立索引后，即可搜索文件名和正文。</p>
            <button class="primary" onclick={addFolder} disabled={adding}><FolderPlus size={16} /> {adding ? '正在选择…' : '选择文件夹'}</button>
          </div>
        {:else if !results.length}
          <div class="empty"><FileSearch size={34} strokeWidth={1.5} /><h3>{query.trim() ? '没有找到匹配的文件' : active ? '正在建立索引' : '这个范围内没有文件'}</h3>
            <p>{query.trim() ? '试试其他关键词，或切换目录和文件类型。' : active ? '扫描到的文件会自动显示。' : '可以添加其他目录或更改文件类型筛选。'}</p></div>
        {:else}
          <div class="result-list">
            {#each results as result (result.id)}
              {const Icon = $derived(categories.find((entry) => entry.id === result.category)?.icon ?? File)}
              <button id={`file-${result.id}`} class={['result-row', { 'row-selected': selected?.id === result.id }]} aria-pressed={selected?.id === result.id}
                onclick={() => select(result)} ondblclick={() => openFile(result)}>
                <span class={`file-icon ${result.category}`}><Icon size={20} /></span>
                <span class="result-text">
                  <strong title={result.name}>{@render marked(result.name)} {#if result.matched==='pinyin'}<small class="pinyin-label">拼音</small>{/if}</strong>
                  <span class="result-path" title={result.path}>{@render marked(parentPath(result.path))}</span>
                  {#if result.snippet}<span class="result-snippet" title={result.snippet}>{result.location} <span class="separator">·</span> {@render marked(result.snippet)}</span>{/if}
                </span>
                <span class="result-meta">{#if result.modified}<span>{dateFormatter.format(result.modified)}</span>{/if}<small>{result.category==='folder' ? '文件夹' : size(result.size)}</small></span>
              </button>
            {/each}
          </div>
          {#if more}<button class="load-more" onclick={() => readResults(page + 1)} disabled={loading}>加载更多 <ArrowDown size={14} /></button>{/if}
        {/if}
      </section>

      {#if selected}
        <aside class="preview" aria-label="文件预览">
          <div class="preview-bar"><h2>文件预览</h2><button class="icon-button" aria-label="关闭预览" title="关闭预览" onclick={() => select(null)}><X size={18} /></button></div>
          <div class="preview-content">
            <span class={`file-icon ${selected.category} preview-file-icon`}><PreviewIcon size={24} /></span>
            <h3>{selected.name}</h3>
            <p class="preview-path">{selected.path}</p>
            <div class="preview-meta"><span>{selected.category==='folder' ? '文件夹' : size(selected.size)}</span>{#if selected.modified}<span>{dateFormatter.format(selected.modified)}</span>{/if}</div>
            <div class="preview-actions">
              <button class="primary" onclick={() => openFile(selected)}>{selected.category==='folder' ? '打开文件夹' : '打开文件'} <ArrowUpRight size={15} /></button>
              <button class="secondary" onclick={() => openFile(selected, true)}><FolderOpen size={16} /> 定位</button>
              <button class="secondary" title="复制路径 (Ctrl+Shift+C)" onclick={() => copyPath(selected)}><Copy size={15} /> 路径</button>
            </div>
            {#if matches.length}
              <div class="match-toolbar"><button class="text-button" aria-expanded={showMatches} onclick={() => {showMatches=!showMatches;}}>{matches.length}{matchesMore ? '+' : ''} 个匹配片段 <ChevronDown size={14}/></button>
                <span><button class="icon-button" aria-label="上一个匹配" disabled={currentMatch<=0} onclick={() => chooseMatch(currentMatch-1)}><ChevronLeft size={15}/></button><small>{currentMatch+1}</small><button class="icon-button" aria-label="下一个匹配" disabled={currentMatch>=matches.length-1 && !matchesMore} onclick={() => chooseMatch(currentMatch+1)}><ChevronRight size={15}/></button></span>
              </div>
              {#if showMatches}<div class="match-list">{#each matches as match,index (`${match.id}-${match.line_offset}`)}<button class={currentMatch===index ? 'source-selected' : ''} onclick={() => chooseMatch(index)}><strong>{match.location}</strong><small title={match.body}>{match.body.replace(/\s+/g,' ')}</small></button>{/each}
                {#if matchesMore}<button class="text-button" onclick={() => loadMatches(selected,true)}>加载更多片段</button>{/if}</div>{/if}
            {/if}
            {#if selected.category!=='folder'}<div class="preview-body">
              {#if previewLoading}
                <p>正在读取预览…</p>
              {:else if preview}
                <div class="preview-label"><strong>{preview.source === 'ocr' ? 'OCR 文字' : preview.from_match ? '命中片段' : '正文节选'}</strong><span>{preview.location}</span><button class="icon-button" aria-label="复制片段" title="复制片段" onclick={copyFragment}><Copy size={13}/></button></div>
                <div class="preview-snippet">{@render marked(selectedMatch?.body || preview.body)}</div>
                {#if selected.detail}<p class="preview-detail">{selected.detail}</p>{/if}
                {#if selected.ocr_detail && selected.ocr_status !== 'text'}<p class="preview-detail">{selected.ocr_detail}</p>{/if}
              {:else}
                <p>{selected.ocr_detail || ocrStates[selected.ocr_status] || selected.detail || states[selected.status] || '暂无预览'}</p>
              {/if}
            </div>
            {#if !previewLoading}<SourceView id={selected.id} chunkId={selectedMatch?.id ?? selected.chunk_id} offset={sourceOffset} {marked}/>{/if}
            {/if}
          </div>
        </aside>
      {/if}
    </div>
  </main>
</div>

<dialog bind:this={removeDialog} aria-labelledby="remove-title">
  {#if removeTarget}
    <h2 id="remove-title">移除搜索目录</h2>
    <p>将清除「{removeTarget.name}」的搜索索引。原文件会保留。</p>
    <div class="dialog-actions"><form method="dialog"><button class="secondary">取消</button></form><button class="danger" onclick={removeFolder} disabled={removing}>移除目录</button></div>
  {/if}
</dialog>

<FilterDialog bind:this={filterDialog} roots={info.roots} onapply={applyFilters} {presets} onsave={savePreset} ondelete={deletePreset} />
<SettingsDialog bind:this={settingsDialog} roots={info.roots} {shortcut} onshortcut={(value) => { shortcut = value; }} onchanged={() => refresh(true)} />
<IndexDialog bind:this={indexDialog} roots={info.roots} revision={info.revision} onchanged={() => refresh(true)}/>

{#if transient}<div class="toast" role="status">{transient}</div>{/if}
