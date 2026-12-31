<script>
  import { invoke } from '@tauri-apps/api/core';
  import { Folder, ScanText, X } from 'lucide-svelte';
  let { roots, shortcut, onshortcut, onchanged } = $props();
  let dialog;
  let languages = $state([]);
  let loading = $state(false);
  let draft = $state('');
  let shortcutMessage = $state('');
  let languageMessage = $state('');
  let saving = $state(false);
  let busyRoot = $state(null);

  export async function show() {
    draft = shortcut?.shortcut ?? '';
    shortcutMessage = shortcut?.warning ?? '';
    dialog.showModal();
    await loadLanguages();
  }

  async function loadLanguages() {
    loading = true;
    languageMessage = '';
    try { languages = await invoke('ocr_languages'); }
    catch (error) { languageMessage = String(error); }
    finally { loading = false; }
  }

  function record(event) {
    const key = event.code.startsWith('Key') ? event.code.slice(3)
      : event.code.startsWith('Digit') ? event.code.slice(5)
      : /^(F\d{1,2}|Space|ArrowUp|ArrowDown|ArrowLeft|ArrowRight|Home|End|PageUp|PageDown)$/.test(event.code) ? event.code : '';
    const modifiers = [event.ctrlKey ? 'Control' : '', event.altKey ? 'Alt' : '', event.shiftKey ? 'Shift' : '', event.metaKey ? 'Super' : ''].filter(Boolean);
    if (!key || !modifiers.length) return;
    event.preventDefault();
    event.stopPropagation();
    draft = [...modifiers, key].join('+');
  }

  async function saveShortcut(event) {
    event.preventDefault();
    if (saving) return;
    saving = true;
    shortcutMessage = '';
    try {
      const state = await invoke('set_global_shortcut', { shortcut: draft });
      onshortcut(state);
      shortcutMessage = state.active ? '全局快捷键已启用' : '全局快捷键已关闭';
    } catch (error) { shortcutMessage = String(error); }
    finally { saving = false; }
  }

  async function setLanguage(root, event) {
    const select = event.currentTarget;
    const language = select.value || null;
    busyRoot = root.id;
    languageMessage = '';
    try {
      await invoke('set_folder_ocr', { id: root.id, language });
      await onchanged();
    } catch (error) {
      select.value = root.ocr_language ?? '';
      languageMessage = String(error);
    } finally { busyRoot = null; }
  }
</script>

<dialog class="panel-dialog settings-dialog" bind:this={dialog} aria-labelledby="settings-title">
  <div class="dialog-title"><h2 id="settings-title">设置</h2><button class="icon-button" aria-label="关闭设置" onclick={() => dialog.close()}><X size={18} /></button></div>
  <section class="settings-block" aria-labelledby="shortcut-heading">
    <h3 id="shortcut-heading">全局快捷键</h3>
    <p>关闭窗口后从系统托盘或全局快捷键唤起搜索。</p>
    <form class="hotkey-form" onsubmit={saveShortcut}>
      <input aria-label="全局快捷键" bind:value={draft} placeholder="按下组合键" onkeydown={record} spellcheck="false" maxlength="70" />
      <button type="submit" class="primary" disabled={saving}>保存</button>
      <button type="button" class="secondary" disabled={saving} onclick={(event) => { draft = ''; event.currentTarget.form.requestSubmit(); }}>关闭热键</button>
    </form>
    {#if shortcutMessage}<div class="setting-note" role="status">{shortcutMessage}</div>{/if}
  </section>
  <section class="settings-block" aria-labelledby="ocr-heading">
    <div class="settings-subtitle"><ScanText size={17} /><h3 id="ocr-heading">离线 OCR</h3></div>
    <p>识别图片及 PDF 扫描页。关闭目录的 OCR 会清除其识别结果，并保留普通正文索引。</p>
    {#if loading}<p>正在检测本机识别语言…</p>
    {:else if !languages.length}<p class="setting-note">未检测到识别语言。请在 Windows「设置 → 时间和语言 → 语言和区域」的语言选项中安装 OCR 或文字识别功能。</p>
    {:else}<p class="setting-note">使用 Windows 内置识别。自动选语言时优先使用简体中文。</p>{/if}
    {#if roots.length}
      <div class="ocr-directories">
        {#each roots as root (root.id)}
          <label class="ocr-directory">
            <span title={root.path}><Folder size={16} /><span>{root.name}</span></span>
            <select aria-label={`${root.name} 的 OCR 语言`} value={root.ocr_language ?? ''} onchange={(event) => setLanguage(root, event)} disabled={busyRoot !== null || loading}>
              <option value="">关闭</option>
              <option value="auto">开启 · 自动</option>
              {#if root.ocr_language && root.ocr_language !== 'auto' && !languages.some((item) => item.id === root.ocr_language)}
                <option value={root.ocr_language}>已选语言不可用</option>
              {/if}
              {#each languages as item (item.id)}<option value={item.id}>{item.name}</option>{/each}
            </select>
          </label>
        {/each}
      </div>
    {:else}<p>添加搜索目录后，可以单独为该目录开启 OCR。</p>{/if}
    {#if languageMessage}<p class="field-error" role="alert">{languageMessage}</p>{/if}
    <button class="text-button refresh-language" onclick={loadLanguages} disabled={loading}>刷新可用语言</button>
  </section>
</dialog>
