import { mount } from 'svelte';
import App from './App.svelte';
import Quick from './Quick.svelte';
import { getCurrentWindow } from '@tauri-apps/api/window';
import './app.css';

let quick = false;
try { quick = getCurrentWindow().label === 'quick'; } catch { /* Browser preview uses the main window. */ }
mount(quick ? Quick : App, { target: document.getElementById('app') });
