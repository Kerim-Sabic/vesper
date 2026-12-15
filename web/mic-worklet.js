// Audio thread half of the local microphone chain. Nothing here can reach the
// network: an AudioWorkletGlobalScope has no fetch, sockets or storage.
import { FRAME, MicProcessor } from "./mic-dsp.js";

class VesperMic extends AudioWorkletProcessor {
  constructor({ processorOptions: o }) {
    super();
    this.input = new Float32Array(FRAME);
    this.output = new Float32Array(FRAME);
    this.filled = 0; // samples waiting in input
    this.ready = 0; // samples of output not yet played
    this.meter = this.capture = false;
    this.running = true;
    let fallback = false;
    try {
      this.mic = new MicProcessor(o.wasm, o.config);
    } catch {
      // The network could not start here. Pass sound through untouched and
      // let the page decide what to do.
      this.mic = new MicProcessor(null, o.config);
      fallback = !!o.wasm;
    }
    this.port.onmessage = ({ data }) => {
      if (data.config) this.mic.configure(data.config);
      if ("meter" in data) this.meter = !!data.meter;
      if ("capture" in data) this.capture = !!data.capture;
      if (data.stop) {
        this.running = false;
        this.mic.destroy();
      }
    };
    this.port.postMessage({ ready: true, ai: !!this.mic.net, fallback });
  }
  process(inputs, outputs) {
    if (!this.running) return false;
    const source = inputs[0]?.[0],
      target = outputs[0][0];
    const count = target.length;
    for (let i = 0; i < count; i++) {
      // Hand out the processed frame at the same position the input fills it,
      // which delays sound by exactly one 10 ms frame.
      target[i] = this.ready > 0 ? this.output[FRAME - this.ready--] : 0;
      this.input[this.filled++] = source ? source[i] : 0;
      if (this.filled === FRAME) {
        const raw = this.capture ? this.input.slice() : null;
        const levels = this.mic.frame(this.input, this.output);
        this.filled = 0;
        this.ready = FRAME;
        if (this.capture) {
          const out = this.output.slice();
          this.port.postMessage({ raw, out, levels }, [raw.buffer, out.buffer]);
        } else if (this.meter) this.port.postMessage({ levels });
      }
    }
    return true;
  }
}
registerProcessor("vesper-mic", VesperMic);
