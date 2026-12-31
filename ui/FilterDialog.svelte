<script>
  let { roots, onapply, onsave, presets, ondelete } = $props();
  let dialog;
  let draft = $state({ scope: null, extensions: '', from: '', to: '', sort: 'relevance', days:null });
  let error = $state('');
  let presetName = $state('');

  export function show(value) {
    draft = { ...value };
    error = '';
    presetName = '';
    dialog.showModal();
  }

  function payload() {
    if (!draft.days && draft.from && draft.to && draft.from > draft.to) {
      error = '开始日期应早于或等于结束日期。';
      return;
    }
    const extensions = draft.extensions.split(/[\s,，;；]+/).filter(Boolean);
    if (extensions.length > 18 || extensions.some((extension) => !/^\.?[a-z\d_-]{1,20}$/i.test(extension))) {
      error = '请输入有效扩展名，最多 18 个，用逗号或空格分隔。';
      return;
    }
    return { ...draft, extensions: extensions.join(', ') };
  }

  function apply(event) {
    event.preventDefault();
    const value=payload();
    if (!value) return;
    onapply(value);
    dialog.close();
  }
</script>

<dialog class="panel-dialog" bind:this={dialog} aria-labelledby="filter-title">
  <h2 id="filter-title">筛选与排序</h2>
  <form onsubmit={apply} class="panel-form">
    {#if presets.length}
      <div class="preset-options" aria-label="已保存筛选">
        {#each presets as preset (preset.id)}
          <span><button type="button" class="preset-chip" onclick={() => { onapply(preset.filters); dialog.close(); }}>{preset.name}</button><button type="button" class="icon-button" aria-label={`删除筛选 ${preset.name}`} onclick={() => ondelete(preset.id)}>×</button></span>
        {/each}
      </div>
    {/if}
    <label class="field">搜索目录
      <select bind:value={draft.scope}>
        <option value={null}>全部已添加目录</option>
        {#each roots as root (root.id)}<option value={root.id}>{root.name}</option>{/each}
      </select>
    </label>
    <label class="field">扩展名
      <input bind:value={draft.extensions} placeholder="例如 pdf, xlsx" maxlength="160" />
    </label>
    <label class="field">修改日期范围<select bind:value={draft.days}><option value={null}>自定义日期</option><option value={7}>最近 7 天</option><option value={30}>最近 30 天</option><option value={90}>最近 90 天</option></select></label>
    <div class="date-fields">
      <label class="field">修改日期从 <input type="date" bind:value={draft.from} disabled={draft.days!==null} /></label>
      <label class="field">修改日期至 <input type="date" bind:value={draft.to} disabled={draft.days!==null} /></label>
    </div>
    <label class="field">排序
      <select bind:value={draft.sort}>
        <option value="relevance">相关性</option>
        <option value="newest">修改时间从新到旧</option>
        <option value="oldest">修改时间从旧到新</option>
        <option value="name">文件名</option>
      </select>
    </label>
    {#if error}<p class="field-error" role="alert">{error}</p>{/if}
    <div class="save-filter"><label class="field">保存当前筛选<input aria-label="筛选名称" bind:value={presetName} maxlength="48" placeholder="例如 项目 A 的近期 PDF" /></label><button type="button" class="secondary" disabled={!presetName.trim()} onclick={async () => { const value=payload(); if (value && await onsave(presetName,value)) presetName=''; }}>保存筛选</button></div>
    <div class="dialog-actions filter-actions">
      <button type="button" class="text-button" onclick={() => { draft = { ...draft, scope: null, extensions: '', from: '', to: '', sort: 'relevance', days:null }; error = ''; }}>清除筛选</button>
      <button type="button" class="secondary" onclick={() => dialog.close()}>取消</button>
      <button type="submit" class="primary">应用</button>
    </div>
  </form>
</dialog>
