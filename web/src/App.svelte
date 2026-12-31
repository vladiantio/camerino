<script lang="ts">
  import {
    Activity,
    ArrowRight,
    Check,
    ChevronDown,
    Circle,
    CircleCheck,
    CircleDot,
    CircleExclamationPoint,
    Clapperboard,
    Eye,
    EyeOff,
    FolderOpen,
    Info,
    Layers,
    LoaderCircle,
    LogIn,
    LogOut,
    Monitor,
    MonitorOff,
    MonitorPlay,
    Pause,
    Play,
    Power,
    RadioTower,
    RefreshCw,
    Scissors,
    Square,
    TriangleExclamationPoint,
    User,
    Video,
    Volume2,
    VolumeX,
    WifiOff,
    X,
  } from '@lucide/svelte';

  type Scene = { id: string; name: string; preview: boolean; program: boolean };
  type AudioChannel = {
    id: string;
    name: string;
    kind: string;
    muted: boolean;
    volume: number;
    active_in_program: boolean;
  };
  type AppEvent = { id: number; level: string; message: string };
  type State = {
    instance: string;
    profile: string;
    profiles: string[];
    recording: boolean;
    recording_paused: boolean;
    recording_elapsed_ms: number;
    recording_file: string | null;
    streaming: boolean;
    stream_state: string;
    stream_bitrate_kbps: number;
    stream_elapsed_ms: number;
    studio_mode: boolean;
    preview_scene: string;
    program_scene: string;
    preview_scene_id: string;
    program_scene_id: string;
    window_visible: boolean;
    scenes: Scene[];
    audio_channels: AudioChannel[];
    transition_selected: string;
    transition_active: boolean;
    confirm_stream_start: boolean;
    confirm_stream_stop: boolean;
    auth_required: boolean;
    web_enabled: boolean;
    preview_enabled: boolean;
    web_error: string | null;
    viewer_count: number;
    max_viewers: number;
    revision: number;
    events: AppEvent[];
  };

  type ModalState = {
    title: string;
    body: string;
    confirmLabel: string;
    destructive: boolean;
    onConfirm: () => void;
  };
  type PendingToast = { text: string; error: boolean };
  type ToasterApi = HTMLOListElement & {
    addToast?: (options: Record<string, unknown>) => string;
  };

  let state: State | null = null;
  let authRequired = false;
  let loginToken = '';
  let loginError = '';
  let loginBusy = false;
  let rememberSession = true;
  let connectionError = false;
  let loadedOnce = false;
  let lastEventId = 0;
  let eventsInitialized = false;
  let previewNonce = 0;
  let previewFailed = false;
  const previewHiddenKey = 'camerino.web.previewHidden';
  function readPreviewHidden(): boolean {
    try {
      return window.localStorage.getItem(previewHiddenKey) === '1';
    } catch {
      return false;
    }
  }
  let previewHidden = readPreviewHidden();
  let modal: ModalState | null = null;
  let selectedProfile = '';
  let pendingAudio: Record<string, boolean> = {};
  let volumeTimers: Record<string, number> = {};
  let toasterEl: HTMLOListElement | undefined;
  let toasterFlushTimer = 0;
  let pendingToasts: PendingToast[] = [];

  function showToast(text: string, error: boolean): boolean {
    const toaster = toasterEl as ToasterApi | undefined;
    if (!toaster || typeof toaster.addToast !== 'function') return false;
    toaster.addToast({
      description: text,
      type: error ? 'error' : 'default',
      timeout: 4500,
      ...(error ? { priority: 'high' } : {}),
    });
    return true;
  }

  function flushToasts() {
    toasterFlushTimer = 0;
    if (pendingToasts.length === 0) return;
    const remaining: PendingToast[] = [];
    for (const item of pendingToasts) {
      if (!showToast(item.text, item.error)) remaining.push(item);
    }
    pendingToasts = remaining;
    if (pendingToasts.length > 0) {
      toasterFlushTimer = window.setTimeout(flushToasts, 50);
    }
  }

  function toast(text: string, error = false) {
    if (showToast(text, error)) return;
    pendingToasts.push({ text, error });
    if (!toasterFlushTimer) {
      toasterFlushTimer = window.setTimeout(flushToasts, 0);
    }
  }

  function textValue(node: HTMLElement, value: string) {
    node.textContent = value;
    return {
      update(next: string) {
        if (node.textContent !== next) node.textContent = next;
      },
    };
  }

  function openDialog(node: HTMLDialogElement) {
    if (!node.open) node.showModal();
    return {
      destroy() {
        if (node.open) node.close();
      },
    };
  }

  function formatDuration(ms: number): string {
    const total = Math.max(0, Math.floor(ms / 1000));
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const s = total % 60;
    const two = (n: number) => String(n).padStart(2, '0');
    return h > 0 ? `${two(h)}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
  }

  function handleEvents(events: AppEvent[]) {
    if (!eventsInitialized) {
      lastEventId = events.reduce((max, event) => Math.max(max, event.id), 0);
      eventsInitialized = true;
      return;
    }
    for (const event of events) {
      if (event.id > lastEventId) {
        lastEventId = event.id;
        toast(event.message, event.level === 'error');
      }
    }
  }

  function mergePendingAudio(incoming: State): State {
    if (!state) return incoming;
    const previous = state.audio_channels;
    incoming.audio_channels = incoming.audio_channels.map((channel) => {
      const old = previous.find((item) => item.id === channel.id);
      if (old && pendingAudio[channel.id]) {
        return { ...channel, volume: old.volume, muted: old.muted };
      }
      return channel;
    });
    return incoming;
  }

  async function fetchState(): Promise<void> {
    try {
      const res = await fetch('/api/state', { cache: 'no-store' });
      if (res.status === 401) {
        authRequired = true;
        state = null;
        loadedOnce = true;
        return;
      }
      if (!res.ok) {
        throw new Error(`HTTP ${res.status}`);
      }
      const data = (await res.json()) as State;
      authRequired = data.auth_required;
      const merged = mergePendingAudio(data);
      state = merged;
      if (!loadedOnce) {
        selectedProfile = merged.profile;
      }
      loadedOnce = true;
      connectionError = false;
      handleEvents(data.events ?? []);
    } catch (error) {
      connectionError = true;
    }
  }

  async function post(path: string, body: Record<string, unknown> = {}, refresh = true) {
    const res = await fetch(path, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-Camerino-Client': 'web',
      },
      body: JSON.stringify(body),
      cache: 'no-store',
    });
    let data: { ok?: boolean; message?: string } = {};
    try {
      data = await res.json();
    } catch {
      data = {};
    }
    if (res.status === 401) {
      authRequired = true;
      state = null;
      throw new Error('Authentication required');
    }
    if (!res.ok || data.ok === false) {
      throw new Error(data.message || `Request failed (${res.status})`);
    }
    if (data.message) {
      toast(data.message);
    }
    if (refresh) {
      await fetchState();
    }
    return data;
  }

  async function run(action: () => Promise<unknown>) {
    try {
      await action();
    } catch (error) {
      toast((error as Error).message || String(error), true);
    }
  }

  async function login() {
    loginBusy = true;
    loginError = '';
    try {
      const res = await fetch('/api/login', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          'X-Camerino-Client': 'web',
        },
        body: JSON.stringify({ token: loginToken.trim(), remember: rememberSession }),
        cache: 'no-store',
      });
      let data: { ok?: boolean; message?: string } = {};
      try {
        data = await res.json();
      } catch {
        data = {};
      }
      if (!res.ok || data.ok === false) {
        loginError = data.message || 'Login failed';
        return;
      }
      loginToken = '';
      loginError = '';
      eventsInitialized = false;
      await fetchState();
    } catch (error) {
      loginError = (error as Error).message || String(error);
    } finally {
      loginBusy = false;
    }
  }

  async function logout() {
    await run(async () => {
      await fetch('/api/logout', {
        method: 'POST',
        headers: {
          'Content-Type': 'application/json',
          'X-Camerino-Client': 'web',
        },
        body: '{}',
        cache: 'no-store',
      });
      state = null;
      authRequired = true;
      eventsInitialized = false;
      rememberSession = true;
    });
  }

  function openConfirm(
    title: string,
    body: string,
    confirmLabel: string,
    destructive: boolean,
    onConfirm: () => void,
  ) {
    modal = { title, body, confirmLabel, destructive, onConfirm };
  }

  function closeModal() {
    if (modal) modal = null;
  }

  function confirmModal() {
    const current = modal;
    modal = null;
    if (current) current.onConfirm();
  }

  function recordAction(action: string) {
    run(() => post('/api/record', { action }));
  }

  function streamAction(action: string) {
    if (!state) return;
    if (action === 'toggle') {
      streamAction(state.streaming ? 'stop' : 'start');
      return;
    }
    if (action === 'start' && state.confirm_stream_start) {
      openConfirm(
        'Start streaming?',
        `Stream profile "${state.profile}" to the configured RTMP server?`,
        'Start Streaming',
        false,
        () => run(() => post('/api/stream', { action: 'start' })),
      );
      return;
    }
    if (action === 'stop' && state.confirm_stream_stop) {
      openConfirm(
        'Stop streaming?',
        `Stop streaming profile "${state.profile}"?`,
        'Stop Streaming',
        true,
        () => run(() => post('/api/stream', { action: 'stop' })),
      );
      return;
    }
    run(() => post('/api/stream', { action }));
  }

  function sceneSelect(scene: Scene) {
    if (!state) return;
    if (state.studio_mode) {
      run(() => post('/api/studio/preview', { scene: scene.id }));
    } else {
      run(() => post('/api/scene', { target: scene.id, cut: false }));
    }
  }

  function sceneCut(scene: Scene) {
    run(() => post('/api/scene', { target: scene.id, cut: true }));
  }

  function toggleStudio() {
    if (!state) return;
    run(() => post('/api/studio-mode', { enabled: !state!.studio_mode }));
  }

  function toggleMute(channel: AudioChannel) {
    pendingAudio = { ...pendingAudio, [channel.id]: true };
    state = {
      ...state!,
      audio_channels: state!.audio_channels.map((item) =>
        item.id === channel.id ? { ...item, muted: !item.muted } : item,
      ),
    };
    run(async () => {
      await post('/api/audio/channel', { id: channel.id, muted: !channel.muted }, false);
      delete pendingAudio[channel.id];
      await fetchState();
    });
  }

  function setVolume(channel: AudioChannel, value: number) {
    const volume = Math.min(1, Math.max(0, value));
    pendingAudio = { ...pendingAudio, [channel.id]: true };
    state = {
      ...state!,
      audio_channels: state!.audio_channels.map((item) =>
        item.id === channel.id ? { ...item, volume } : item,
      ),
    };
    if (volumeTimers[channel.id]) {
      window.clearTimeout(volumeTimers[channel.id]);
    }
    volumeTimers[channel.id] = window.setTimeout(() => {
      delete volumeTimers[channel.id];
      run(async () => {
        await post('/api/audio/channel', { id: channel.id, volume }, false);
        delete pendingAudio[channel.id];
        await fetchState();
      });
    }, 150);
  }

  function clampVolume(value: number): number {
    return Math.min(1, Math.max(0, value));
  }

  function handleVolumeChange(channel: AudioChannel, event: Event) {
    const detail = (event as CustomEvent<{ values?: number[] }>).detail;
    const value = detail?.values?.[0];
    if (typeof value === 'number' && Number.isFinite(value)) {
      setVolume(channel, value);
    }
  }

  function handleProfileChange(event: Event) {
    const detail = (event as CustomEvent<{ value?: string }>).detail;
    if (typeof detail?.value === 'string') {
      selectedProfile = detail.value;
    }
  }

  function switchProfile() {
    if (!state || !selectedProfile || selectedProfile === state.profile) return;
    run(() => post('/api/profile', { name: selectedProfile }));
  }

  function quit() {
    if (!state) return;
    let body = 'Camerino will stop and exit.';
    if (state.recording || state.streaming) {
      const parts = [];
      if (state.recording) parts.push('recording');
      if (state.streaming) parts.push('streaming');
      const what = parts.join(' and ');
      body = `${what.charAt(0).toUpperCase() + what.slice(1)} ${
        parts.length > 1 ? 'are' : 'is'
      } in progress. Quitting will stop ${parts.length > 1 ? 'both' : 'it'}${
        state.recording ? ' and finalize the recording' : ''
      }.`;
    }
    openConfirm('Quit Camerino?', body, 'Quit', true, () =>
      run(() => post('/api/quit', { confirmed: true }, false)),
    );
  }

  function retryPreview() {
    previewFailed = false;
    previewNonce += 1;
  }

  function togglePreview() {
    previewHidden = !previewHidden;
    try {
      window.localStorage.setItem(previewHiddenKey, previewHidden ? '1' : '0');
    } catch {
      // Ignore unavailable or blocked localStorage.
    }
    if (!previewHidden) {
      previewFailed = false;
      previewNonce += 1;
    }
  }

  fetchState();
  const poll = window.setInterval(fetchState, 500);
  window.addEventListener('beforeunload', () => window.clearInterval(poll));
</script>

{#if modal}
  <dialog
    class="alert-dialog"
    aria-labelledby="confirm-dialog-title"
    aria-describedby="confirm-dialog-description"
    on:close={closeModal}
    use:openDialog
  >
    <div>
      <header>
        {#if modal.destructive}
          <figure data-variant="destructive"><TriangleExclamationPoint aria-hidden="true" /></figure>
        {:else}
          <figure><CircleExclamationPoint aria-hidden="true" /></figure>
        {/if}
        <h2 data-slot="title" id="confirm-dialog-title">{modal.title}</h2>
        <p data-slot="description" id="confirm-dialog-description">{modal.body}</p>
      </header>
      <footer>
        <button type="button" class="btn" data-variant="outline" data-close-dialog on:click={closeModal}>
          Cancel
        </button>
        <button
          type="button"
          class="btn"
          data-variant={modal.destructive ? 'destructive' : 'primary'}
          data-close-dialog
          on:click={confirmModal}
        >
          {modal.confirmLabel}
        </button>
      </footer>
    </div>
  </dialog>
{/if}

{#if authRequired && !state}
  <main class="login">
    <div class="card login-card">
      <header>
        <h1 data-slot="title" class="brand-title"><Clapperboard aria-hidden="true" />Camerino</h1>
        <p data-slot="description">Enter the web token from Preferences → Web to control this instance.</p>
      </header>
      <section>
        <form class="login-form" on:submit|preventDefault={login}>
          <div class="field">
            <label class="label" for="token">Web token</label>
            <input
              class="input"
              id="token"
              type="password"
              autocomplete="current-password"
              bind:value={loginToken}
              placeholder="Token"
              disabled={loginBusy}
              aria-invalid={loginError ? 'true' : undefined}
            />
          </div>
          <div class="field" data-orientation="horizontal">
            <input
              class="checkbox"
              type="checkbox"
              id="remember-session"
              bind:checked={rememberSession}
              disabled={loginBusy}
            />
            <section>
              <label class="label" for="remember-session">Remember this session</label>
              <p>Stay signed in on this browser until you log out or the token is regenerated.</p>
            </section>
          </div>
          {#if loginError}
            <div class="alert" data-variant="destructive" role="alert">
              <CircleExclamationPoint aria-hidden="true" />
              <section><p>{loginError}</p></section>
            </div>
          {/if}
          <button class="btn" type="submit" disabled={loginBusy || !loginToken.trim()} aria-busy={loginBusy}>
            {#if loginBusy}
              <span class="spinner" data-icon="inline-start" aria-hidden="true"></span>
            {:else}
              <LogIn aria-hidden="true" data-icon="inline-start" />
            {/if}
            {loginBusy ? 'Signing in…' : 'Sign in'}
          </button>
        </form>
      </section>
    </div>
  </main>
{:else if !state}
  <main class="login">
    <div class="card login-card status-card">
      <header>
        <h1 data-slot="title" class="brand-title"><Clapperboard aria-hidden="true" />Camerino</h1>
      </header>
      <section>
        {#if connectionError}
          <div class="alert" data-variant="destructive" role="alert">
            <WifiOff aria-hidden="true" />
            <section><p>Cannot reach Camerino.</p></section>
          </div>
        {:else}
          <div class="connecting" role="status">
            <span class="spinner" data-size="sm" aria-hidden="true"></span>
            <span>Connecting…</span>
          </div>
        {/if}
      </section>
    </div>
  </main>
{:else}
  <main class="shell">
    <header class="topbar">
      <div class="brand">
        <h1><Clapperboard aria-hidden="true" />Camerino</h1>
        <span class="badge" data-variant={connectionError ? 'destructive' : 'secondary'} class:online={!connectionError}>
          {#if connectionError}
            <WifiOff aria-hidden="true" data-icon="inline-start" />
          {:else if state.instance === 'gui'}
            <Monitor aria-hidden="true" data-icon="inline-start" />
          {:else}
            <Activity aria-hidden="true" data-icon="inline-start" />
          {/if}
          {connectionError ? 'Disconnected' : state.instance === 'gui' ? 'GUI' : 'Background'}
        </span>
      </div>
      <div class="top-actions">
        {#if state.auth_required}
          <button type="button" class="btn" data-variant="outline" data-size="sm" on:click={logout}>
            <LogOut aria-hidden="true" data-icon="inline-start" />
            Logout
          </button>
        {/if}
      </div>
    </header>

    {#if connectionError}
      <div class="alert" data-variant="destructive" role="alert">
        <WifiOff aria-hidden="true" />
        <section><p>Cannot reach Camerino.</p></section>
      </div>
    {/if}

    <section class="card preview-card">
      <header class="preview-head">
        <h2 data-slot="title" class="card-title"><MonitorPlay aria-hidden="true" />Program</h2>
        <p data-slot="description">{state.program_scene || '—'}</p>
        <div data-slot="action" class="preview-actions">
          {#if state.preview_enabled}
            <button
              type="button"
              class="btn"
              data-variant="ghost"
              data-size="icon-sm"
              aria-label={previewHidden ? 'Show preview' : 'Hide preview'}
              title={previewHidden ? 'Show preview' : 'Hide preview'}
              on:click={togglePreview}
            >
              {#if previewHidden}
                <EyeOff aria-hidden="true" />
              {:else}
                <Eye aria-hidden="true" />
              {/if}
            </button>
          {/if}
          <span
            class="badge"
            data-variant={state.streaming ? 'outline' : 'secondary'}
            class:live={state.streaming && state.stream_state === 'live'}
          >
            {#if state.streaming}
              {#if state.stream_state === 'reconnecting'}
                <RefreshCw aria-hidden="true" data-icon="inline-start" />
              {:else}
                <RadioTower aria-hidden="true" data-icon="inline-start" />
              {/if}
            {:else}
              <Circle aria-hidden="true" data-icon="inline-start" />
            {/if}
            {state.streaming
              ? state.stream_state === 'reconnecting'
                ? 'Stream reconnecting'
                : 'Live'
              : 'Idle'}
          </span>
        </div>
      </header>
      <section class="card-body preview-body">
        {#if !state.preview_enabled}
          <p class="preview-notice">
            <MonitorOff aria-hidden="true" />
            <span>Preview disabled</span>
          </p>
        {:else if previewHidden}
          <p class="preview-notice">
            <EyeOff aria-hidden="true" />
            <span>Preview hidden</span>
          </p>
        {:else}
          <div class="preview-frame">
            {#if previewFailed}
              <div class="preview-error">
                <div class="empty">
                  <header>
                    <figure><MonitorOff aria-hidden="true" /></figure>
                    <p>Preview stream unavailable (disconnected or too many viewers).</p>
                  </header>
                  <section>
                    <button type="button" class="btn" data-variant="outline" data-size="sm" on:click={retryPreview}>
                      <RefreshCw aria-hidden="true" data-icon="inline-start" />
                      Retry
                    </button>
                  </section>
                </div>
              </div>
            {/if}
            {#if !previewFailed}
              <img
                src={`/preview.mjpeg?t=${previewNonce}`}
                alt="Program preview"
                on:error={() => (previewFailed = true)}
              />
            {/if}
          </div>
        {/if}
        <div class="status-row">
          <span class="badge" data-variant={state.recording ? 'destructive' : 'secondary'}>
            {#if state.recording}
              <CircleDot aria-hidden="true" data-icon="inline-start" />
            {:else}
              <Circle aria-hidden="true" data-icon="inline-start" />
            {/if}
            {#if state.recording}
              Rec {state.recording_paused ? 'paused' : ''} · {formatDuration(state.recording_elapsed_ms)}
            {:else}
              Not recording
            {/if}
          </span>
          <span
            class="badge"
            data-variant={state.streaming ? 'outline' : 'secondary'}
            class:live={state.streaming && state.stream_state === 'live'}
          >
            {#if state.streaming}
              {#if state.stream_state === 'reconnecting'}
                <RefreshCw aria-hidden="true" data-icon="inline-start" />
              {:else}
                <RadioTower aria-hidden="true" data-icon="inline-start" />
              {/if}
            {:else}
              <Circle aria-hidden="true" data-icon="inline-start" />
            {/if}
            {#if state.streaming}
              {state.stream_state === 'reconnecting' ? 'Reconnecting' : 'Streaming'} · {formatDuration(
                state.stream_elapsed_ms,
              )} · {state.stream_bitrate_kbps} kbps
            {:else}
              Not streaming
            {/if}
          </span>
        </div>
        {#if state.recording_file}
          <p class="file-path">
            <FolderOpen aria-hidden="true" />
            <span>{state.recording_file}</span>
          </p>
        {/if}
        {#if state.web_error}
          <div class="alert" data-variant="destructive" role="alert">
            <CircleExclamationPoint aria-hidden="true" />
            <section><p>Web server: {state.web_error}</p></section>
          </div>
        {/if}
      </section>
    </section>

    <section class="card">
      <header>
        <h2 data-slot="title" class="card-title"><Video aria-hidden="true" />Outputs</h2>
      </header>
      <section class="card-body">
        <div class="button-row">
          <button
            type="button"
            class="btn"
            data-variant={state.streaming ? 'destructive' : 'primary'}
            disabled={state.transition_active}
            on:click={() => streamAction('toggle')}
          >
            {#if state.streaming}
              <Square aria-hidden="true" data-icon="inline-start" />
            {:else}
              <RadioTower aria-hidden="true" data-icon="inline-start" />
            {/if}
            {state.streaming ? 'Stop Streaming' : 'Start Streaming'}
          </button>
          <button
            type="button"
            class="btn"
            data-variant={state.recording ? 'destructive' : 'primary'}
            on:click={() => recordAction(state!.recording ? 'stop' : 'start')}
          >
            {#if state.recording}
              <Square aria-hidden="true" data-icon="inline-start" />
            {:else}
              <CircleDot aria-hidden="true" data-icon="inline-start" />
            {/if}
            {state.recording ? 'Stop Recording' : 'Start Recording'}
          </button>
          {#if state.recording}
            <button
              type="button"
              class="btn"
              data-variant="outline"
              on:click={() => recordAction(state!.recording_paused ? 'resume' : 'pause')}
            >
              {#if state.recording_paused}
                <Play aria-hidden="true" data-icon="inline-start" />
              {:else}
                <Pause aria-hidden="true" data-icon="inline-start" />
              {/if}
              {state.recording_paused ? 'Resume' : 'Pause'}
            </button>
          {/if}
        </div>
        {#if state.transition_active}
          <div class="inline-status" role="status">
            <span class="spinner" data-size="sm" aria-hidden="true"></span>
            <span>Transition in progress…</span>
          </div>
        {/if}
      </section>
    </section>

    <section class="card">
      <header class="scenes-header">
        <h2 data-slot="title" class="card-title"><Layers aria-hidden="true" />Scenes</h2>
        <div data-slot="action" class="header-action">
          <div class="field" data-orientation="horizontal">
            <input
              class="switch"
              type="checkbox"
              role="switch"
              id="studio-mode"
              checked={state.studio_mode}
              on:change={toggleStudio}
            />
            <label class="label" for="studio-mode">Studio Mode</label>
          </div>
        </div>
      </header>
      <section class="card-body">
        {#if state.studio_mode}
          <div class="studio-info">
            <div class="studio-stat">
              <span class="label">Preview</span>
              <strong>{state.preview_scene || '—'}</strong>
            </div>
            <div class="studio-stat">
              <span class="label">Program</span>
              <strong>{state.program_scene || '—'}</strong>
            </div>
          </div>
          <div class="button-row">
            <button type="button" class="btn" on:click={() => run(() => post('/api/studio/take', {}))}>
              <ArrowRight aria-hidden="true" data-icon="inline-start" />
              Take ({state.transition_selected})
            </button>
            <button type="button" class="btn" data-variant="outline" on:click={() => run(() => post('/api/studio/cut', {}))}>
              <Scissors aria-hidden="true" data-icon="inline-start" />
              Cut
            </button>
          </div>
        {/if}
        <div class="scene-list">
          {#each state.scenes as scene (scene.id)}
            <div class="scene-row" class:is-program={scene.program} class:is-preview={scene.preview}>
              <button type="button" class="btn scene-main" data-variant="outline" on:click={() => sceneSelect(scene)}>
                <span class="scene-name">{scene.name}</span>
                {#if scene.program || (state.studio_mode && scene.preview)}
                  <span class="badges">
                    {#if scene.program}
                      <span class="badge" data-variant="destructive">
                        <RadioTower aria-hidden="true" data-icon="inline-start" />Program
                      </span>
                    {/if}
                    {#if state.studio_mode && scene.preview}
                      <span class="badge" data-variant="primary">
                        <Eye aria-hidden="true" data-icon="inline-start" />Preview
                      </span>
                    {/if}
                  </span>
                {/if}
              </button>
              <button type="button" class="btn" data-variant="outline" data-size="sm" on:click={() => sceneCut(scene)}>
                <Scissors aria-hidden="true" data-icon="inline-start" />
                Cut
              </button>
            </div>
          {/each}
        </div>
      </section>
    </section>

    <section class="card">
      <header>
        <h2 data-slot="title" class="card-title"><Volume2 aria-hidden="true" />Audio</h2>
      </header>
      <section class="card-body">
        {#if state.audio_channels.length === 0}
          <div class="empty">
            <header>
              <figure><VolumeX aria-hidden="true" /></figure>
              <h2>No audio channels in this profile.</h2>
            </header>
          </div>
        {:else}
          <div class="audio-list">
            {#each state.audio_channels as channel (channel.id)}
              <div class="item audio-row" data-variant="outline" class:inactive={!channel.active_in_program}>
                <section>
                  <div class="audio-head">
                    <span class="audio-name">
                      {#if channel.muted}
                        <VolumeX aria-hidden="true" />
                      {:else}
                        <Volume2 aria-hidden="true" />
                      {/if}
                      {channel.name}
                    </span>
                    <button
                      type="button"
                      class="btn"
                      data-variant={channel.muted ? 'destructive' : 'outline'}
                      data-size="sm"
                      on:click={() => toggleMute(channel)}
                    >
                      {#if channel.muted}
                        <Volume2 aria-hidden="true" data-icon="inline-start" />
                      {:else}
                        <VolumeX aria-hidden="true" data-icon="inline-start" />
                      {/if}
                      {channel.muted ? 'Unmute' : 'Mute'}
                    </button>
                  </div>
                  <div class="volume-row">
                    <div
                      class="slider"
                      data-step="0.01"
                      style={`--slider-start: 0; --slider-end: ${clampVolume(channel.volume)}`}
                      on:change={(event) => handleVolumeChange(channel, event)}
                    >
                      <div data-slot="control">
                        <div data-slot="track">
                          <div data-slot="range"></div>
                        </div>
                        <div
                          data-slot="thumb"
                          role="slider"
                          aria-label={`${channel.name} volume`}
                          aria-valuemin="0"
                          aria-valuemax="1"
                          aria-valuenow={channel.volume}
                          aria-orientation="horizontal"
                          tabindex="0"
                          style={`--slider-ratio: ${clampVolume(channel.volume)}`}
                        ></div>
                      </div>
                    </div>
                    <span class="volume-value">{Math.round(channel.volume * 100)}%</span>
                  </div>
                </section>
              </div>
            {/each}
          </div>
        {/if}
      </section>
    </section>

    <section class="card">
      <header>
        <h2 data-slot="title" class="card-title"><User aria-hidden="true" />Profile</h2>
      </header>
      <section class="card-body">
        <div class="profile-row">
          <div class="select profile-select" on:change={handleProfileChange}>
            <input type="hidden" data-slot="input" name="profile" value={selectedProfile} />
            <button
              type="button"
              role="combobox"
              aria-haspopup="listbox"
              aria-expanded="false"
              aria-controls="profile-panel"
              aria-label="Profile"
              data-placeholder={!selectedProfile}
            >
              <span data-slot="value" use:textValue={selectedProfile || 'Select a profile'}></span>
              <ChevronDown aria-hidden="true" />
            </button>
            <div data-popover data-side="bottom" aria-hidden="true" id="profile-panel">
              <div role="listbox" aria-label="Profile">
                {#each state.profiles as name (name)}
                  <div role="option" aria-selected={name === selectedProfile} data-value={name}>
                    <span data-slot="text">{name}</span>
                    <span data-slot="indicator" aria-hidden="true">
                      <Check aria-hidden="true" />
                    </span>
                  </div>
                {/each}
              </div>
            </div>
          </div>
          <button
            type="button"
            class="btn"
            data-variant="outline"
            disabled={selectedProfile === state.profile || state.recording || state.streaming}
            on:click={switchProfile}
          >
            <RefreshCw aria-hidden="true" data-icon="inline-start" />
            Switch
          </button>
        </div>
        {#if state.recording || state.streaming}
          <p class="note">Profile cannot be switched while recording or streaming.</p>
        {/if}
      </section>
    </section>

    <section class="card">
      <section class="card-body">
        <div class="button-row">
          <button type="button" class="btn" data-variant="outline" on:click={() => run(() => post('/api/show', {}))}>
            <Monitor aria-hidden="true" data-icon="inline-start" />
            Show window
          </button>
          <button type="button" class="btn" data-variant="destructive" on:click={quit}>
            <Power aria-hidden="true" data-icon="inline-start" />
            Quit Camerino
          </button>
        </div>
        <p class="metadata">
          <Eye aria-hidden="true" />
          <span>{state.viewer_count}/{state.max_viewers} preview viewers · rev {state.revision}</span>
        </p>
      </section>
    </section>
  </main>
{/if}

<ol class="toaster" bind:this={toasterEl} data-toast-limit="3" role="list" aria-label="Notifications">
  <template data-slot="toast-template">
    <li class="toast">
      <div data-slot="content" role="status" aria-atomic="true">
        <span data-slot="icon" hidden></span>
        <section>
          <p data-slot="title" hidden></p>
          <p data-slot="description" hidden></p>
        </section>
        <button
          type="button"
          class="btn"
          data-variant="outline"
          data-size="sm"
          data-slot="action"
          aria-label="Notification action"
          hidden
        ></button>
        <button type="button" data-slot="close">
          <X aria-hidden="true" />
          <span>Dismiss</span>
        </button>
      </div>
    </li>
  </template>
  <template data-toast-icon="success"><CircleCheck aria-hidden="true" /></template>
  <template data-toast-icon="info"><Info aria-hidden="true" /></template>
  <template data-toast-icon="warning"><TriangleExclamationPoint aria-hidden="true" /></template>
  <template data-toast-icon="error"><CircleExclamationPoint aria-hidden="true" /></template>
  <template data-toast-icon="loading"><LoaderCircle aria-hidden="true" /></template>
</ol>
