// The capture context supplies 16 kHz mono. Batch the short render blocks to
// avoid waking React for every 128 samples. The output is always silent.
class Recorder extends AudioWorkletProcessor {
  constructor() {
    super()
    this.block = new Int16Array(1600)
    this.used = 0
    this.peak = 0
    this.port.onmessage = () => {
      this.finished = true
      this.port.postMessage({ samples: this.block.slice(0, this.used), done: true })
    }
  }

  process(inputs) {
    if (this.finished) return false
    const input = inputs[0][0]
    if (input) for (const sample of input) {
      this.peak = Math.max(this.peak, Math.abs(sample))
      this.block[this.used++] = Math.max(-32768, Math.min(32767, Math.round(sample * 32768)))
      if (this.used === this.block.length) {
        this.port.postMessage({ samples: this.block, peak: this.peak })
        this.used = 0
        this.peak = 0
      }
    }
    return true
  }
}
registerProcessor('harness-recorder', Recorder)
