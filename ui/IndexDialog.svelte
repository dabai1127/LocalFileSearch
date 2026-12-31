<script>
  import { invoke } from '@tauri-apps/api/core';
  import { FolderMinus, Pause, Play, RotateCcw, Square, X } from 'lucide-svelte';
  let { roots, revision, onchanged } = $props();
  let dialog;
  let visible = $state(false);
  let id = $state(null);
  let data = $state(null);
  let failure = $state('');
  let busy = $state(false);
  let counter = 0;
  const root = $derived(roots.find(item => item.id===id));
  const states = { pending:'等待处理',error:'失败',unavailable:'缺少语言',partial:'部分完成',skipped:'已跳过' };

  export function show(scope) {
    id=scope ?? roots[0]?.id ?? null;
    data=null; failure=''; visible=true; dialog.showModal();
  }

  async function refresh(target) {
    if (!target) return;
    const token=++counter;
    try { const response=await invoke('index_details',{id:target}); if (token===counter) data=response; }
    catch(error) { if (token===counter) failure=String(error); }
  }

  $effect(() => { revision; if (visible && id) refresh(id); });

  async function act(command,args) {
    busy=true; failure='';
    try { await invoke(command,args); await onchanged(); await refresh(id); }
    catch(error) { failure=String(error); }
    finally { busy=false; }
  }
</script>

<dialog class="panel-dialog index-dialog" bind:this={dialog} onclose={() => { visible=false; counter++; }} aria-labelledby="index-heading">
  <div class="dialog-title"><h2 id="index-heading">索引管理</h2><button class="icon-button" aria-label="关闭索引管理" onclick={() => dialog.close()}><X size={18}/></button></div>
  {#if roots.length}
    <label class="field">搜索目录<select bind:value={id} onchange={() => { data=null; failure=''; }}>{#each roots as item (item.id)}<option value={item.id}>{item.name}</option>{/each}</select></label>
    {#if root}
      <p class="index-summary">{root.task_state==='paused' ? '已暂停' : root.task_state==='cancelled' ? '已取消' : root.scanning!==null ? `正在扫描 · 已扫描 ${root.scanning} 项` : '运行中'} · {root.files} 个文件 · {data?.pending ?? '–'} 个待处理 · {data?.failed ?? '–'} 个异常</p>
      {#if root.warning}<p class="field-error">{root.warning}</p>{/if}
      <div class="index-controls">
        {#if root.task_state==='running'}
          <button class="secondary" disabled={busy} onclick={() => act('index_action',{id,action:'paused'})}><Pause size={15}/> 暂停</button>
          <button class="secondary" disabled={busy} onclick={() => act('index_action',{id,action:'cancelled'})}><Square size={14}/> 取消任务</button>
        {:else}
          <button class="primary" disabled={busy} onclick={() => act('index_action',{id,action:'running'})}><Play size={15}/> {root.task_state==='cancelled' ? '重新开始' : '继续'}</button>
          {#if root.task_state==='paused'}<button class="secondary" disabled={busy} onclick={() => act('index_action',{id,action:'cancelled'})}><Square size={14}/> 取消任务</button>{/if}
        {/if}
        <button class="secondary" disabled={busy} onclick={() => act('exclude_folder',{id})}><FolderMinus size={15}/> 排除子目录</button>
      </div>
    {/if}
    {#if data?.excluded.length}
      <h3>已排除目录</h3>
      <ul class="index-list">
        {#each data.excluded as path (path)}<li><span title={path}>{path}</span><button class="text-button" disabled={busy} onclick={() => act('include_folder',{id,path})}>恢复索引</button></li>{/each}
      </ul>
    {/if}
    {#if data?.issues.length}
      <h3>待处理与异常文件</h3>
      <ul class="index-list">
        {#each data.issues as item (item.id)}
          <li><span title={item.path}><strong>{item.name}</strong><small>{states[item.status] ?? item.status}{item.total ? ` · OCR ${item.page}/${item.total} 页` : ''}{item.detail ? ` · ${item.detail}` : ''}</small></span><button class="icon-button" title="重试此文件" aria-label={`重试 ${item.name}`} disabled={busy} onclick={() => act('retry_index_file',{id:item.id})}><RotateCcw size={15}/></button></li>
        {/each}
      </ul>
    {:else if data}<p>当前目录没有待处理或异常文件。</p>{/if}
  {:else}<p>添加搜索目录后即可管理索引。</p>{/if}
  {#if failure}<p class="field-error" role="alert">{failure}</p>{/if}
</dialog>
