// The capture context supplies 16 kHz mono. Batch the short render blocks to
// avoid waking React for every 128 samples. The output is always silent.
class Recorder extends AudioWorkletProcessor {
  constructor() {
    super()
    this.block = new Int16Array(1600)
    this.used = 0
    this.peak = 0
    this.sentSignal = false
    this.port.onmessage = () => {
      this.finished = true
      this.port.postMessage({ samples: this.block.slice(0, this.used), done: true })
    }
  }

  flush() {
    if (this.peak > 0) this.sentSignal = true
    const samples = this.used === this.block.length ? this.block : this.block.subarray(0, this.used)
    this.port.postMessage({ samples, peak: this.peak / 32768 })
    this.used = 0
    this.peak = 0
  }

  process(inputs) {
    if (this.finished) return false
    const input = inputs[0][0]
    if (input) for (const sample of input) {
      const pcm = Math.max(-32768, Math.min(32767, Math.round(sample * 32768)))
      this.peak = Math.max(this.peak, Math.abs(pcm))
      this.block[this.used++] = pcm
      if (this.used === this.block.length) this.flush()
    }
    // Let the UI confirm input on the first audible quantum, then batch as usual.
    if (!this.sentSignal && this.peak > 0) this.flush()
    return true
  }
}
registerProcessor('harness-recorder', Recorder)
