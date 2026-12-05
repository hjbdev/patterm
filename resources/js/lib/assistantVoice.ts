import { randomId } from './randomId';
import { botsApi, typedApi } from '../api/client';

// One GPT-Live voice call. A browser with WebRTC owns the microphone and the
// peer, and Patterm relays only the offer and answer. The desktop shell's
// WebKitGTK has getUserMedia but no RTCPeerConnection, so it sends PCM over
// the signed-in Patterm socket and plays the PCM Codex sends back. Either
// way, audio never passes through a provider API in Patterm.
export type VoiceStatus = 'connecting' | 'connected' | 'ended' | 'failed';

const PCM_RATE = 24_000;
const AUDIO_QUEUE = 8;

export class AssistantVoiceSession {
  private peer: RTCPeerConnection | null = null;
  private microphone: MediaStream | null = null;
  private audio: HTMLAudioElement | null = null;
  private context: AudioContext | null = null;
  private output: AnalyserNode | null = null;
  private input: AnalyserNode | null = null;
  private capture: AudioNode | null = null;
  private mute: GainNode | null = null;
  private releaseAudio: (() => void) | null = null;
  private releaseConnection: (() => void) | null = null;
  private playhead = 0;
  private pendingAudio = 0;
  private readonly samples = new Uint8Array(512);
  private stopped = false;
  // Names this call to the server from the start, so hanging up ends only
  // this call, even one still connecting, and never a newer one.
  private readonly callId = randomId();
  // A host-qualified bot belongs to a paired host; the typed route names it.
  private readonly host: string | null;

  constructor(
    // The bot the call is with, and its name for the call controls.
    private readonly bot: { id: string; name: string; processId?: string | undefined },
    private readonly onStatus: (status: VoiceStatus, detail?: string) => void,
    private readonly controls: { hangUp(): void; toggleMute(): void } = { hangUp() {}, toggleMute() {} }
  ) {
    const at = bot.id.indexOf(':');
    this.host = at > 0 ? bot.id.slice(0, at) : null;
  }

  async start(): Promise<void> {
    if (this.host && typeof RTCPeerConnection !== 'function') {
      throw new Error('The Patterm shell cannot carry voice for a paired host yet. Use a WebRTC browser for this bot.');
    }
    if (!navigator.mediaDevices?.getUserMedia) {
      throw new Error('Voice needs microphone access, which browsers only allow over HTTPS or on localhost.');
    }
    this.onStatus('connecting');
    this.microphone = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true } })
      .catch((error: unknown) => { throw microphoneError(error); });
    if (this.stopped) return this.release();
    if (typeof RTCPeerConnection === 'function') await this.startWebRtc();
    else await this.startSocketAudio();
  }

  private async startWebRtc(): Promise<void> {
    this.context = new AudioContext();
    this.input = this.analyser(this.context.createMediaStreamSource(this.microphone!));

    const peer = new RTCPeerConnection();
    this.peer = peer;
    peer.onconnectionstatechange = () => {
      if (this.stopped) return;
      if (peer.connectionState === 'connected') {
        this.claimMediaSession();
        this.onStatus('connected');
      }
      else if (peer.connectionState === 'failed') this.fail('The voice connection failed. Check that this network allows WebRTC.');
      else if (peer.connectionState === 'disconnected') this.onStatus('connecting');
    };
    peer.ontrack = (event) => {
      const stream = event.streams[0] ?? new MediaStream([event.track]);
      this.audio = new Audio();
      this.audio.autoplay = true;
      this.audio.srcObject = stream;
      void this.audio.play().catch(() => undefined);
      if (this.context) this.output = this.analyser(this.context.createMediaStreamSource(stream));
    };
    for (const track of this.microphone!.getAudioTracks()) peer.addTrack(track, this.microphone!);
    // OpenAI's WebRTC endpoint expects the client to open its events channel.
    peer.createDataChannel('oai-events');
    await peer.setLocalDescription(await peer.createOffer());
    const answer = (typedApi()
      ? await window.patterm.socketCall!('patterm:voice:start', {
          bot_id: this.bot.id,
          call_id: this.callId,
          sdp: peer.localDescription?.sdp ?? '',
          ...(this.bot.processId ? { process_id: this.bot.processId } : {})
        })
      : await window.patterm.call('bot_voice_start', { bot_id: this.bot.id, sdp: peer.localDescription?.sdp ?? '', call_id: this.callId })) as { sdp?: unknown };
    if (this.stopped) return this.hangUp();
    if (typeof answer?.sdp !== 'string') throw new Error(`${this.bot.name} did not answer the voice call`);
    await peer.setRemoteDescription({ type: 'answer', sdp: answer.sdp });
  }

  // WebKitGTK's audio path: capture PCM, send bounded chunks, play the PCM
  // Codex returns. Patterm's signed-in socket carries both and the server
  // bridges to the native Codex realtime call.
  private async startSocketAudio(): Promise<void> {
    if (this.host) {
      throw new Error('The Patterm shell cannot carry voice for a paired host yet. Use a WebRTC browser for this bot.');
    }
    if (!window.patterm.socketCall || !window.patterm.voiceAudio || !window.patterm.onVoiceAudio) {
      throw new Error('This Patterm shell does not support voice audio. Update Patterm.');
    }
    // The signed-in socket carries both the start and the audio, so the
    // server binds the call to this browser's actual ClientId.
    const answer = await window.patterm.socketCall('patterm:voice:start', {
      bot_id: this.bot.id,
      call_id: this.callId,
      ...(this.bot.processId ? { process_id: this.bot.processId } : {})
    }) as { sdp?: unknown };
    if (this.stopped) return this.hangUp();
    if (!answer || (typeof answer === 'object' && 'sdp' in answer && answer.sdp === undefined)) {
      throw new Error(`${this.bot.name} did not answer the voice call`);
    }
    this.context = new AudioContext();
    const source = this.context.createMediaStreamSource(this.microphone!);
    this.input = this.analyser(source);
    this.releaseAudio = window.patterm.onVoiceAudio((raw) => this.playAudio(raw));
    await this.startCapture(source);
    void this.context.resume().catch(() => undefined);
    // The signed-in socket is this call's only path. If it drops, no server
    // event can reach this client, so end the call locally and let the user
    // retry rather than leaving the microphone open.
    this.releaseConnection = window.patterm.onConnectionChanged?.((state) => {
      if (state !== 'connected') this.fail('Patterm disconnected, so the voice call ended. Try again.');
    }) ?? null;
    if (this.stopped) return;
    this.claimMediaSession();
    this.onStatus('connected');
  }

  private async startCapture(source: MediaStreamAudioSourceNode): Promise<void> {
    const context = this.context!;
    const mute = context.createGain();
    mute.gain.value = 0;
    mute.connect(context.destination);
    this.mute = mute;
    if (context.audioWorklet) {
      try {
        const code = `class PattermVoiceProcessor extends AudioWorkletProcessor {
          process(inputs) {
            const channel = inputs[0] && inputs[0][0];
            if (channel) this.port.postMessage(channel.slice(0));
            return true;
          }
        }
        registerProcessor('patterm-voice', PattermVoiceProcessor);`;
        const url = URL.createObjectURL(new Blob([code], { type: 'application/javascript' }));
        try { await context.audioWorklet.addModule(url); } finally { URL.revokeObjectURL(url); }
        const node = new AudioWorkletNode(context, 'patterm-voice');
        node.port.onmessage = (event) => this.sendPcm(event.data as Float32Array);
        source.connect(node);
        node.connect(mute);
        this.capture = node;
        return;
      } catch {
        // Older WebKitGTK: fall through to the script processor.
      }
    }
    const node = context.createScriptProcessor(4096, 1, 1);
    node.onaudioprocess = (event) => this.sendPcm(event.inputBuffer.getChannelData(0));
    source.connect(node);
    node.connect(mute);
    this.capture = node;
  }

  private sendPcm(input: Float32Array): void {
    if (this.stopped || this.pendingAudio >= AUDIO_QUEUE) return;
    const pcm = resample(input, this.context?.sampleRate ?? PCM_RATE, PCM_RATE);
    if (!pcm.length) return;
    this.pendingAudio += 1;
    void window.patterm.voiceAudio!({
      call_id: this.callId,
      data: encodePcm(pcm),
      sample_rate: PCM_RATE,
      num_channels: 1,
      samples_per_channel: pcm.length
    }).catch(() => undefined).finally(() => { this.pendingAudio = Math.max(0, this.pendingAudio - 1); });
  }

  private playAudio(raw: unknown): void {
    if (this.stopped) return;
    const chunk = raw as {
      call_id?: unknown; callId?: unknown; data?: unknown;
      sample_rate?: unknown; sampleRate?: unknown;
      num_channels?: unknown; numChannels?: unknown;
    } | null;
    const callId = chunk?.callId ?? chunk?.call_id;
    const rate = chunk?.sampleRate ?? chunk?.sample_rate;
    const channelsIn = chunk?.numChannels ?? chunk?.num_channels;
    if (!chunk || callId !== this.callId) return;
    if (typeof chunk.data !== 'string' || typeof rate !== 'number' || typeof channelsIn !== 'number') return;
    const context = this.context;
    if (!context || context.state === 'closed') return;
    const samples = decodePcm(chunk.data);
    if (!samples.length) return;
    const channels = Math.max(1, Math.min(2, Math.trunc(channelsIn)));
    const frames = Math.floor(samples.length / channels);
    if (!frames) return;
    const buffer = context.createBuffer(channels, frames, rate);
    for (let channel = 0; channel < channels; channel += 1) {
      const out = buffer.getChannelData(channel);
      for (let frame = 0; frame < frames; frame += 1) out[frame] = samples[frame * channels + channel]! / 32768;
    }
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(context.destination);
    // Never let a slow client build a long delay: if playback is behind or
    // far ahead, start from now instead.
    const at = Math.max(context.currentTime, this.playhead);
    const bounded = Math.min(at, context.currentTime + 0.25);
    this.playhead = bounded + buffer.duration;
    source.start(bounded);
  }

  // Whether a settled server event names this call. Servers that predate
  // call IDs send none, which still ends the current call.
  owns(callId: unknown): boolean {
    return typeof callId !== 'string' || callId === this.callId;
  }

  setMuted(muted: boolean): void {
    for (const track of this.microphone?.getAudioTracks() ?? []) track.enabled = !muted;
    void (navigator.mediaSession as CallMediaSession | undefined)?.setMicrophoneActive?.(!muted)?.catch?.(() => undefined);
  }

  // Loudness from 0 to 1 for the speaker and the microphone, read per frame.
  levels(): { output: number; input: number } {
    return { output: this.level(this.output), input: this.level(this.input) };
  }

  async stop(): Promise<void> {
    if (this.stopped) return;
    this.stopped = true;
    this.release();
    this.onStatus('ended');
    await this.hangUp();
  }

  private async hangUp(): Promise<void> {
    await (typedApi()
      ? botsApi.voiceStop(this.callId, this.host ?? undefined)
      : window.patterm.call('bot_voice_stop', { call_id: this.callId })).catch(() => undefined);
  }

  private fail(detail: string): void {
    if (this.stopped) return;
    this.stopped = true;
    this.release();
    this.onStatus('failed', detail);
    void this.hangUp();
  }

  private analyser(source: MediaStreamAudioSourceNode): AnalyserNode {
    const node = source.context.createAnalyser();
    node.fftSize = 512;
    source.connect(node);
    return node;
  }

  private level(node: AnalyserNode | null): number {
    if (!node) return 0;
    node.getByteTimeDomainData(this.samples);
    let sum = 0;
    for (const sample of this.samples) {
      const value = (sample - 128) / 128;
      sum += value * value;
    }
    return Math.min(1, Math.sqrt(sum / this.samples.length) * 4);
  }

  // Presents the call to the operating system, so it keeps running with call
  // controls in the notification shade or lock screen while another app or tab
  // is in front. Browsers keep an active WebRTC call's audio running in the
  // background; this makes it visible and controllable there.
  private claimMediaSession(): void {
    const media = navigator.mediaSession as CallMediaSession | undefined;
    if (!media || typeof MediaMetadata === 'undefined') return;
    media.metadata = new MediaMetadata({ title: this.bot.name, artist: 'Patterm voice call' });
    media.playbackState = 'playing';
    const handle = (action: string, handler: (() => void) | null) => {
      try { media.setActionHandler(action as MediaSessionAction, handler); } catch { /* unsupported action */ }
    };
    handle('hangup', () => this.controls.hangUp());
    handle('togglemicrophone', () => this.controls.toggleMute());
    handle('pause', () => this.controls.toggleMute());
    handle('play', () => this.controls.toggleMute());
    void media.setMicrophoneActive?.(true)?.catch?.(() => undefined);
  }

  private releaseMediaSession(): void {
    const media = navigator.mediaSession as CallMediaSession | undefined;
    if (!media) return;
    for (const action of ['hangup', 'togglemicrophone', 'pause', 'play']) {
      try { media.setActionHandler(action as MediaSessionAction, null); } catch { /* unsupported action */ }
    }
    media.metadata = null;
    media.playbackState = 'none';
  }

  private release(): void {
    this.releaseMediaSession();
    this.releaseConnection?.();
    this.releaseConnection = null;
    this.releaseAudio?.();
    this.releaseAudio = null;
    this.peer?.close();
    this.peer = null;
    if (this.capture) {
      try { this.capture.disconnect(); } catch { /* already gone */ }
      if ('onaudioprocess' in this.capture) (this.capture as ScriptProcessorNode).onaudioprocess = null;
      if ('port' in this.capture) (this.capture as AudioWorkletNode).port.onmessage = null;
    }
    this.capture = null;
    if (this.mute) {
      try { this.mute.disconnect(); } catch { /* already gone */ }
    }
    this.mute = null;
    for (const track of this.microphone?.getTracks() ?? []) track.stop();
    this.microphone = null;
    if (this.audio) this.audio.srcObject = null;
    this.audio = null;
    void this.context?.close().catch(() => undefined);
    this.context = null;
    this.output = null;
    this.input = null;
    this.playhead = 0;
  }
}

// Browsers report a dismissed or blocked prompt as terse DOM errors.
function microphoneError(error: unknown): Error {
  const name = error instanceof DOMException ? error.name : '';
  if (name === 'NotAllowedError') return new Error('Microphone access was not allowed. Allow it for this site, then try again.');
  if (name === 'NotFoundError') return new Error('No microphone was found. Connect one, then try again.');
  if (name === 'NotReadableError') return new Error('The microphone is in use by another app.');
  return error instanceof Error ? error : new Error(String(error));
}

function resample(input: Float32Array, from: number, to: number): Float32Array {
  if (!input.length || from === to) return input;
  const length = Math.max(1, Math.round(input.length * to / from));
  const out = new Float32Array(length);
  const ratio = from / to;
  for (let index = 0; index < length; index += 1) {
    const position = index * ratio;
    const low = Math.floor(position);
    const fraction = position - low;
    const high = Math.min(input.length - 1, low + 1);
    out[index] = (input[low] ?? 0) * (1 - fraction) + (input[high] ?? 0) * fraction;
  }
  return out;
}

function encodePcm(samples: Float32Array): string {
  const bytes = new Uint8Array(samples.length * 2);
  const view = new DataView(bytes.buffer);
  for (let index = 0; index < samples.length; index += 1) {
    const value = Math.max(-1, Math.min(1, samples[index] ?? 0));
    view.setInt16(index * 2, value < 0 ? value * 0x8000 : value * 0x7fff, true);
  }
  let binary = '';
  for (let at = 0; at < bytes.length; at += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  }
  return btoa(binary);
}

function decodePcm(data: string): Int16Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return new Int16Array(bytes.buffer, 0, Math.floor(bytes.byteLength / 2));
}

// Call actions from the Media Session spec that TypeScript's DOM types lack.
type CallMediaSession = MediaSession & { setMicrophoneActive?(active: boolean): Promise<void> | void };
