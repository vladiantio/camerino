<script lang="ts">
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
    web_error: string | null;
    viewer_count: number;
    max_viewers: number;
    revision: number;
    events: AppEvent[];
  };

  type Toast = { id: number; text: string; error: boolean };
  type ModalState = {
    title: string;
    body: string;
    confirmLabel: string;
    destructive: boolean;
    onConfirm: () => void;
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
  let modal: ModalState | null = null;
  let toasts: Toast[] = [];
  let toastSeq = 1;
  let selectedProfile = '';
  let pendingAudio: Record<string, boolean> = {};
  let volumeTimers: Record<string, number> = {};

  function toast(text: string, error = false) {
    const id = toastSeq++;
    toasts = [...toasts, { id, text, error }];
    window.setTimeout(() => {
      toasts = toasts.filter((t) => t.id !== id);
    }, 4500);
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
    openConfirm(
      'Quit Camerino?',
      body,
      'Quit',
      true,
      () => run(() => post('/api/quit', { confirmed: true }, false)),
    );
  }

  function retryPreview() {
    previewFailed = false;
    previewNonce += 1;
  }

  fetchState();
  const poll = window.setInterval(fetchState, 500);
  window.addEventListener('beforeunload', () => window.clearInterval(poll));
</script>

{#if toasts.length > 0}
  <div class="toasts" aria-live="polite">
    {#each toasts as item (item.id)}
      <div class="toast" class:error={item.error}>{item.text}</div>
    {/each}
  </div>
{/if}

{#if modal}
  <div class="modal-backdrop" role="presentation">
    <div class="modal" role="dialog" aria-modal="true" aria-label={modal.title}>
      <h2>{modal.title}</h2>
      <p>{modal.body}</p>
      <div class="modal-actions">
        <button class="secondary" on:click={() => (modal = null)}>Cancel</button>
        <button class:destructive={modal.destructive} class:primary={!modal.destructive} on:click={confirmModal}>
          {modal.confirmLabel}
        </button>
      </div>
    </div>
  </div>
{/if}

{#if authRequired && !state}
  <main class="login">
    <div class="card login-card">
      <h1>Camerino</h1>
      <p class="muted">Enter the web token from Preferences → Web to control this instance.</p>
      <form on:submit|preventDefault={login}>
        <label for="token">Web token</label>
        <input
          id="token"
          type="password"
          autocomplete="current-password"
          bind:value={loginToken}
          placeholder="Token"
          disabled={loginBusy}
        />
        <label class="checkbox">
          <input type="checkbox" bind:checked={rememberSession} disabled={loginBusy} />
          Remember this session
        </label>
        <p class="muted hint">Stay signed in on this browser until you log out or the token is regenerated.</p>
        {#if loginError}
          <p class="error">{loginError}</p>
        {/if}
        <button class="primary" type="submit" disabled={loginBusy || !loginToken.trim()}>
          {loginBusy ? 'Signing in…' : 'Sign in'}
        </button>
      </form>
    </div>
  </main>
{:else if !state}
  <main class="login">
    <div class="card login-card">
      <h1>Camerino</h1>
      <p class="muted">{connectionError ? 'Cannot reach Camerino.' : 'Connecting…'}</p>
    </div>
  </main>
{:else}
  <main class="shell">
    <header class="topbar">
      <div class="brand">
        <h1>Camerino</h1>
        <span class="pill" class:online={!connectionError} class:offline={connectionError}>
          {connectionError ? 'Disconnected' : state.instance === 'gui' ? 'GUI' : 'Background'}
        </span>
      </div>
      <div class="top-actions">
        {#if state.auth_required}
          <button class="secondary compact" on:click={logout}>Logout</button>
        {/if}
      </div>
    </header>

    <section class="preview-card">
      <div class="preview-head">
        <div>
          <h2>Program</h2>
          <p class="muted">{state.program_scene || '—'}</p>
        </div>
        <span class="pill" class:live={state.streaming && state.stream_state === 'live'}>
          {state.streaming
            ? state.stream_state === 'reconnecting'
              ? 'Stream reconnecting'
              : 'Live'
            : 'Idle'}
        </span>
      </div>
      <div class="preview-frame">
        {#if previewFailed}
          <div class="preview-error">
            <p>Preview stream unavailable (disconnected or too many viewers).</p>
            <button class="secondary" on:click={retryPreview}>Retry</button>
          </div>
        {/if}
        <img
          src={`/preview.mjpeg?t=${previewNonce}`}
          alt="Program preview"
          on:error={() => (previewFailed = true)}
        />
      </div>
      <div class="status-row">
        <span class:active={state.recording}>
          {#if state.recording}
            Rec {state.recording_paused ? 'paused' : ''} · {formatDuration(state.recording_elapsed_ms)}
          {:else}
            Not recording
          {/if}
        </span>
        <span class:active={state.streaming}>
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
        <p class="file-path">{state.recording_file}</p>
      {/if}
      {#if state.web_error}
        <p class="error">Web server: {state.web_error}</p>
      {/if}
    </section>

    <section class="card">
      <div class="section-head">
        <h2>Outputs</h2>
      </div>
      <div class="button-row">
        <button
          class:destructive={state.recording}
          class:primary={!state.recording}
          on:click={() => recordAction(state!.recording ? 'stop' : 'start')}
        >
          {state.recording ? 'Stop Recording' : 'Start Recording'}
        </button>
        {#if state.recording}
          <button class="secondary" on:click={() => recordAction(state!.recording_paused ? 'resume' : 'pause')}>
            {state.recording_paused ? 'Resume' : 'Pause'}
          </button>
        {/if}
        <button
          class:destructive={state.streaming}
          class:primary={!state.streaming}
          disabled={state.transition_active}
          on:click={() => streamAction('toggle')}
        >
          {state.streaming ? 'Stop Streaming' : 'Start Streaming'}
        </button>
      </div>
      {#if state.transition_active}
        <p class="muted">Transition in progress…</p>
      {/if}
    </section>

    <section class="card">
      <div class="section-head">
        <h2>Scenes</h2>
        <label class="toggle">
          <input type="checkbox" checked={state.studio_mode} on:change={toggleStudio} />
          Studio Mode
        </label>
      </div>
      {#if state.studio_mode}
        <div class="studio-info">
          <div>
            <span class="label">Preview</span>
            <strong>{state.preview_scene || '—'}</strong>
          </div>
          <div>
            <span class="label">Program</span>
            <strong>{state.program_scene || '—'}</strong>
          </div>
        </div>
        <div class="button-row">
          <button class="primary" on:click={() => run(() => post('/api/studio/take', {}))}>
            Take ({state.transition_selected})
          </button>
          <button class="secondary" on:click={() => run(() => post('/api/studio/cut', {}))}>
            Cut
          </button>
        </div>
      {/if}
      <div class="scene-list">
        {#each state.scenes as scene (scene.id)}
          <div class="scene-row" class:is-program={scene.program} class:is-preview={scene.preview}>
            <button class="scene-main" on:click={() => sceneSelect(scene)}>
              <span class="scene-name">{scene.name}</span>
              <span class="badges">
                {#if scene.program}<span class="badge program">Program</span>{/if}
                {#if state.studio_mode && scene.preview}<span class="badge preview">Preview</span>{/if}
              </span>
            </button>
            <button class="secondary compact" on:click={() => sceneCut(scene)}>Cut</button>
          </div>
        {/each}
      </div>
    </section>

    <section class="card">
      <div class="section-head">
        <h2>Audio</h2>
      </div>
      {#if state.audio_channels.length === 0}
        <p class="muted">No audio channels in this profile.</p>
      {:else}
        <div class="audio-list">
          {#each state.audio_channels as channel (channel.id)}
            <div class="audio-row" class:inactive={!channel.active_in_program}>
              <div class="audio-head">
                <span class="audio-name">{channel.name}</span>
                <button
                  class="secondary compact"
                  class:muted={channel.muted}
                  on:click={() => toggleMute(channel)}
                >
                  {channel.muted ? 'Unmute' : 'Mute'}
                </button>
              </div>
              <div class="volume-row">
                <input
                  type="range"
                  min="0"
                  max="1"
                  step="0.01"
                  value={channel.volume}
                  aria-label={`${channel.name} volume`}
                  on:input={(event) =>
                    setVolume(channel, Number((event.currentTarget as HTMLInputElement).value))}
                />
                <span class="volume-value">{Math.round(channel.volume * 100)}%</span>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <section class="card">
      <div class="section-head">
        <h2>Profile</h2>
      </div>
      <div class="profile-row">
        <select bind:value={selectedProfile} aria-label="Profile">
          {#each state.profiles as name (name)}
            <option value={name} selected={name === state.profile}>{name}</option>
          {/each}
        </select>
        <button
          class="secondary"
          disabled={selectedProfile === state.profile || state.recording || state.streaming}
          on:click={switchProfile}
        >
          Switch
        </button>
      </div>
      {#if state.recording || state.streaming}
        <p class="muted">Profile cannot be switched while recording or streaming.</p>
      {/if}
    </section>

    <section class="card">
      <div class="button-row">
        <button class="secondary" on:click={() => run(() => post('/api/show', {}))}>Show window</button>
        <button class="destructive" on:click={quit}>Quit Camerino</button>
      </div>
      <p class="muted metadata">
        {state.viewer_count}/{state.max_viewers} preview viewers · rev {state.revision}
      </p>
    </section>
  </main>
{/if}
