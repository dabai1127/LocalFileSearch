<script>
  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { ArrowUpRight, File, Folder, Search, X } from 'lucide-svelte';
  let query = $state('');
  let hits = $state([]);
  let selected = $state(0);
  let failure = $state('');
  let input;
  let timer;
  let sequence = 0;
  let searching = $state(false);

  async function refresh() {
    const id = ++sequence;
    searching = true;
    try {
      const response = await invoke('search', { request: { query, mode: 'all', page: 0 } });
      if (id === sequence) { hits = response.hits.slice(0,12); selected = 0; failure = ''; }
    } catch (error) { if (id === sequence) failure = String(error); }
    finally { if (id === sequence) searching = false; }
  }

  async function open(hit, reveal = false) {
    if (!hit) return;
    try { await invoke('open_file', { id: hit.id, reveal }); await invoke('hide_quick'); }
    catch (error) { failure = String(error); }
  }

  function keydown(event) {
    if (event.isComposing) return;
    if (event.key === 'Escape') { invoke('hide_quick'); return; }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      selected = Math.max(0,Math.min(hits.length-1,selected+(event.key === 'ArrowDown' ? 1 : -1)));
      document.getElementById(`quick-${selected}`)?.scrollIntoView({block:'nearest'});
    } else if (event.key === 'Enter' && !searching && !timer && event.target === input) {
      event.preventDefault(); open(hits[selected],event.ctrlKey);
    } else if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === 'c' && hits[selected]) {
      event.preventDefault(); invoke('copy_path',{id:hits[selected].id}).then(() => invoke('hide_quick')).catch(error => { failure=String(error); });
    }
  }

  onMount(() => {
    const teardown = listen('focus-quick', () => { input?.focus(); input?.select(); refresh(); });
    return () => { clearTimeout(timer); teardown.then(stop => stop()).catch(() => {}); };
  });
</script>

<svelte:window onkeydown={keydown} />
<main class="quick-window">
  <header class="quick-search">
    <Search size={22} /><input aria-label="快速搜索" bind:this={input} bind:value={query} maxlength="160" placeholder="找文件、文件夹或正文…" oninput={() => { sequence++; clearTimeout(timer); timer=setTimeout(() => { timer=undefined; refresh(); },100); }} />
    <button class="icon-button" title="隐藏" aria-label="隐藏快速搜索" onclick={() => invoke('hide_quick')}><X size={17}/></button>
  </header>
  <div class="quick-results" aria-busy={searching}>
    {#if failure}<p>{failure}</p>
    {:else if !hits.length}<p>{searching ? '正在搜索…' : query ? '没有找到匹配项' : '输入关键词，或在主窗口添加检索目录。'}</p>
    {:else}
      {#each hits as hit, index (hit.id)}
        <button id={`quick-${index}`} class={['quick-hit',{'quick-selected':index===selected}]} onclick={() => open(hit)}>
          <span class="file-icon">{#if hit.category==='folder'}<Folder size={17}/>{:else}<File size={17}/>{/if}</span>
          <span><strong>{hit.name}</strong><small>{hit.snippet || hit.path}</small></span>
        </button>
      {/each}
    {/if}
  </div>
  <footer class="quick-footer"><span><kbd>↑ ↓</kbd> 选择 <kbd>Enter</kbd> 打开</span><button class="text-button" onclick={() => invoke('show_main',{query})}>在主窗口查看 <ArrowUpRight size={14}/></button></footer>
</main>
