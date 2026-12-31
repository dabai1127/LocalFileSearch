<script>
  import { invoke } from '@tauri-apps/api/core';
  import { ChevronLeft,ChevronRight,Expand,X } from 'lucide-svelte';
  let { id,chunkId,offset,marked } = $props();
  let context=$state(null);
  let loading=$state(false);
  let failure=$state('');
  let token=0;
  let zoom=$state();

  async function load(file,chunk,page,lineOffset) {
    const request=++token;
    loading=true; failure='';
    try {
      const value=await invoke('source_context',{id:file,chunkId:chunk,page,lineOffset});
      if (token===request) context=value;
    } catch (error) { if (token===request) { context=null; failure=String(error); } }
    finally { if (token===request) loading=false; }
  }

  $effect(() => { context=null; if (id) load(id,chunkId,null,offset); });
</script>

{#snippet controls(value)}
  {#if value.total>1}
    <button class="icon-button" aria-label="上一页" disabled={loading || value.page<=1} onclick={() => load(id,chunkId,value.page-1,offset)}><ChevronLeft size={16}/></button>
    <small>第 {value.page} / {value.total} 页</small>
    <button class="icon-button" aria-label="下一页" disabled={loading || value.page>=value.total} onclick={() => load(id,chunkId,value.page+1,offset)}><ChevronRight size={16}/></button>
  {/if}
{/snippet}

{#if context?.kind==='image'}
  <div class="source-view" aria-busy={loading}>
    <div class="source-toolbar"><strong>原图</strong><span>{@render controls(context)}<button class="icon-button" aria-label="放大原图" onclick={() => zoom.showModal()}><Expand size={16}/></button></span></div>
    <button class="source-image-button" aria-label="查看大图" onclick={() => zoom.showModal()}><img alt={`原文第 ${context.page} 页`} src={context.image}/></button>
    <dialog class="zoom-dialog" bind:this={zoom} aria-label="原图预览">
      <div class="source-toolbar"><strong>原图预览</strong><span>{@render controls(context)}<button class="icon-button" aria-label="关闭原图预览" onclick={() => zoom.close()}><X size={18}/></button></span></div>
      <img src={context.image} alt={`原文第 ${context.page} 页`}/>
    </dialog>
  </div>
{:else if context?.kind==='text'}
  <div class="source-view"><div class="source-toolbar"><strong>原文上下文</strong><small>第 {context.line} 行</small></div>
    <ol class="source-lines" start={context.first}>
      {#each context.lines as line,index}
        <li class={context.first+index===context.line ? 'source-selected' : ''}><span>{context.first+index}</span><code>{@render marked(line)}</code></li>
      {/each}
    </ol>
  </div>
{:else if context?.kind==='sheet'}
  <div class="source-view"><div class="source-toolbar"><strong>{context.sheet}</strong><small>第 {context.row+1} 行</small></div>
    <div class="sheet-wrap"><table class="sheet-preview">
      <thead><tr><th scope="col">行</th>{#each context.rows[0]?.cells ?? [] as cell}<th scope="col">{cell.address.replace(/\d+$/,'')}</th>{/each}</tr></thead>
      <tbody>{#each context.rows as row (row.number)}<tr><th scope="row">{row.number}</th>{#each row.cells as cell (cell.address)}<td class={cell.selected ? 'source-selected' : ''} title={cell.address}>{@render marked(cell.value)}</td>{/each}</tr>{/each}</tbody>
    </table></div>
  </div>
{:else if loading}<p class="source-note">正在打开原文…</p>
{:else if failure}<p class="source-note" role="status">{failure}</p>{/if}
