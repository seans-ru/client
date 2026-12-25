/**
 * Frame stream → WebGL canvas (frame-stream player).
 *
 * Rust renders mpv offscreen (`vo=libmpv`) and streams raw RGBA frames over a
 * loopback HTTP body (see `src-tauri/src/player/frames.rs`). This module parses
 * that stream into a reusable buffer (no per-frame `append()`/`slice()` churn)
 * and paints the newest frame into a `<canvas>` via `gl.texSubImage2D` when
 * dimensions stay unchanged.
 *
 * Wire format per frame (little-endian):
 *   `u32 width | u32 height | f64 pts | u32 pixelBytes | u32 reserved | RGBA…`
 * Pixels are bottom-up rows (GL order) — the vertex shader flips Y.
 */

import { logHttpStart } from "../../lib/httpTrace";

const HEADER_BYTES = 24;
const MAX_FRAME_BYTES = 3840 * 2160 * 4;
const INITIAL_BUFFER_BYTES = 256 * 1024;

export type FramePacketData = {
  width: number;
  height: number;
  pts: number;
  pixels: Uint8Array;
};

export type FrameHandler = (frame: FramePacketData) => void;

/**
 * Clamp CSS viewport dimensions to physical pixels with a DPR cap and a
 * uniform aspect-ratio-preserving max box (even dimensions `>= 2`).
 */
export function clampCanvasRenderSize(
  cssWidth: number,
  cssHeight: number,
  devicePixelRatio = 1,
  maxDpr = 1.5,
  maxWidth = 1920,
  maxHeight = 1080,
): { width: number; height: number; effectiveDpr: number } {
  const w = Number.isFinite(cssWidth) && cssWidth > 0 ? cssWidth : 0;
  const h = Number.isFinite(cssHeight) && cssHeight > 0 ? cssHeight : 0;
  if (w < 1 || h < 1) {
    return { width: 2, height: 2, effectiveDpr: 1 };
  }
  const rawDpr =
    Number.isFinite(devicePixelRatio) && devicePixelRatio > 0
      ? devicePixelRatio
      : 1;
  const effectiveDpr = Math.min(rawDpr, Math.max(0.5, maxDpr));
  const scale = Math.min(effectiveDpr, maxWidth / w, maxHeight / h);
  const even = (value: number) => Math.max(2, Math.round(value) & ~1);
  return {
    width: even(w * scale),
    height: even(h * scale),
    effectiveDpr,
  };
}

/**
 * Zero-copy ring/linear binary parser for the raw RGBA frame stream.
 * Reuses a single growable `Uint8Array` and compacts unread tail bytes only
 * when needed, avoiding per-frame `append()` / `slice()` allocations.
 */
export class FrameStreamParser {
  private buf = new Uint8Array(INITIAL_BUFFER_BYTES);
  private readPos = 0;
  private writePos = 0;

  private ensureCapacity(extraBytes: number): void {
    const unread = this.writePos - this.readPos;
    const needed = unread + extraBytes;
    if (needed <= this.buf.length) {
      if (this.writePos + extraBytes > this.buf.length && this.readPos > 0) {
        this.buf.copyWithin(0, this.readPos, this.writePos);
        this.writePos = unread;
        this.readPos = 0;
      }
      return;
    }
    // Compact first before deciding to grow.
    if (this.readPos > 0) {
      this.buf.copyWithin(0, this.readPos, this.writePos);
      this.writePos = unread;
      this.readPos = 0;
    }
    let nextCap = Math.max(INITIAL_BUFFER_BYTES, this.buf.length * 2);
    while (nextCap < needed) nextCap *= 2;
    const grown = new Uint8Array(nextCap);
    grown.set(this.buf.subarray(0, unread), 0);
    this.buf = grown;
    this.writePos = unread;
    this.readPos = 0;
  }

  reset(): void {
    this.readPos = 0;
    this.writePos = 0;
  }

  /**
   * Append a network chunk and emit every complete frame via zero-copy
   * `subarray` views valid until the next `pushChunk()` or `reset()`.
   */
  pushChunk(chunk: Uint8Array, onFrame: FrameHandler): void {
    if (chunk.length === 0) return;
    this.ensureCapacity(chunk.length);
    this.buf.set(chunk, this.writePos);
    this.writePos += chunk.length;

    while (this.writePos - this.readPos >= HEADER_BYTES) {
      const view = new DataView(
        this.buf.buffer,
        this.buf.byteOffset + this.readPos,
        HEADER_BYTES,
      );
      const width = view.getUint32(0, true);
      const height = view.getUint32(4, true);
      const pts = view.getFloat64(8, true);
      const pixelBytes = view.getUint32(16, true);
      const total = HEADER_BYTES + pixelBytes;

      if (
        width <= 0 ||
        height <= 0 ||
        pixelBytes > MAX_FRAME_BYTES ||
        pixelBytes !== width * height * 4
      ) {
        // Corrupt header — resync by dropping buffered bytes.
        this.readPos = this.writePos;
        break;
      }
      if (this.writePos - this.readPos < total) {
        break;
      }
      const start = this.readPos + HEADER_BYTES;
      const end = this.readPos + total;
      onFrame({
        width,
        height,
        pts,
        pixels: this.buf.subarray(start, end),
      });
      this.readPos = end;
    }

    if (this.readPos === this.writePos) {
      this.readPos = 0;
      this.writePos = 0;
    } else if (this.readPos > INITIAL_BUFFER_BYTES / 2) {
      const unread = this.writePos - this.readPos;
      this.buf.copyWithin(0, this.readPos, this.writePos);
      this.readPos = 0;
      this.writePos = unread;
    }
  }
}

/** Continuous reader for the loopback frame stream. */
export class FrameStream {
  private controller: AbortController | null = null;

  async connect(url: string, onFrame: FrameHandler): Promise<void> {
    this.close();
    const controller = new AbortController();
    this.controller = controller;
    // Stream body is parsed as frames - record the connect only.
    const traceDone = logHttpStart("GET", url, { kind: "stream" });
    let response: Response;
    try {
      response = await fetch(url, {
        cache: "no-store",
        signal: controller.signal,
      });
    } catch (cause) {
      traceDone(undefined, cause);
      throw cause;
    }
    traceDone(response.status, undefined, { body: "<stream>" });
    if (!response.ok || !response.body) {
      throw new Error(`frame stream: HTTP ${response.status}`);
    }

    const reader = response.body.getReader();
    const parser = new FrameStreamParser();

    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (!value || value.length === 0) continue;
        parser.pushChunk(value, onFrame);
      }
    } catch (error) {
      if ((error as Error)?.name !== "AbortError") {
        console.warn("[player] frame stream:", error);
      }
    }
  }

  close(): void {
    this.controller?.abort();
    this.controller = null;
  }
}

/* ------------------------------------------------------------- WebGL sink */

const VERTEX_SHADER = `
attribute vec2 a_pos;
varying vec2 v_uv;
void main() {
  v_uv = vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5);
  gl_Position = vec4(a_pos, 0.0, 1.0);
}
`;

const FRAGMENT_SHADER_HIGHP = `
precision highp float;
varying vec2 v_uv;
uniform sampler2D u_tex;
void main() {
  gl_FragColor = texture2D(u_tex, v_uv);
}
`;

const FRAGMENT_SHADER_MEDIUMP = `
precision mediump float;
varying vec2 v_uv;
uniform sampler2D u_tex;
void main() {
  gl_FragColor = texture2D(u_tex, v_uv);
}
`;

/** Draws incoming frames into a canvas via WebGL (latest-frame wins). */
export class CanvasVideoRenderer {
  private gl: WebGLRenderingContext | null = null;
  private program: WebGLProgram | null = null;
  private texture: WebGLTexture | null = null;
  private uTex: WebGLUniformLocation | null = null;
  private rafId = 0;
  private latest: { width: number; height: number; pixels: Uint8Array } | null =
    null;
  /** Two alternating staging buffers so `push()` avoids per-frame GC churn. */
  private staging: [Uint8Array | null, Uint8Array | null] = [null, null];
  private stagingIdx = 0;
  /** Last allocated GL texture dimensions (uses `texSubImage2D` when unchanged). */
  private texWidth = 0;
  private texHeight = 0;
  /** Optional display backing size separate from FBO texture size (GPU upscale). */
  private displayW = 0;
  private displayH = 0;
  private frameDrawn = false;

  constructor(private canvas: HTMLCanvasElement) {
    const gl =
      canvas.getContext("webgl", {
        alpha: false,
        antialias: false,
        preserveDrawingBuffer: true,
      }) ?? null;
    if (!gl) {
      console.warn("[player] WebGL context unavailable — canvas stays black");
      return;
    }
    this.gl = gl;

    const compile = (type: number, source: string): WebGLShader | null => {
      const shader = gl.createShader(type);
      if (!shader) return null;
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        console.warn("[player] shader:", gl.getShaderInfoLog(shader));
        gl.deleteShader(shader);
        return null;
      }
      return shader;
    };

    const hasHighp =
      gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.HIGH_FLOAT)?.precision
        ? gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.HIGH_FLOAT)!.precision > 0
        : false;
    const vs = compile(gl.VERTEX_SHADER, VERTEX_SHADER);
    const fs = compile(
      gl.FRAGMENT_SHADER,
      hasHighp ? FRAGMENT_SHADER_HIGHP : FRAGMENT_SHADER_MEDIUMP,
    );
    const program = vs && fs ? gl.createProgram() : null;
    if (!program || !vs || !fs) return;
    gl.attachShader(program, vs);
    gl.attachShader(program, fs);
    gl.linkProgram(program);
    gl.deleteShader(vs);
    gl.deleteShader(fs);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      console.warn("[player] program:", gl.getProgramInfoLog(program));
      return;
    }
    this.program = program;
    gl.useProgram(program);

    const buffer = gl.createBuffer();
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    // Full-screen triangle strip (two triangles).
    gl.bufferData(
      gl.ARRAY_BUFFER,
      new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]),
      gl.STATIC_DRAW,
    );
    const aPos = gl.getAttribLocation(program, "a_pos");
    gl.enableVertexAttribArray(aPos);
    gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 0, 0);

    this.uTex = gl.getUniformLocation(program, "u_tex");
    this.texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
  }

  /**
   * Set canvas backing size independently of the FBO frame size so WebGL
   * hardware smoothly upscales a 1080p FBO texture onto 1440p/4K displays.
   */
  setDisplaySize(width: number, height: number): void {
    const w = Math.max(2, Math.round(width));
    const h = Math.max(2, Math.round(height));
    if (this.displayW === w && this.displayH === h) return;
    this.displayW = w;
    this.displayH = h;
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
  }

  /** Queue a frame for drawing (dropped when a newer one arrives first). */
  push(width: number, height: number, pixels: Uint8Array<ArrayBufferLike>): void {
    if (!this.gl) return;
    if (!this.frameDrawn) {
      const mid = (((height / 2) | 0) * width + ((width / 2) | 0)) * 4;
      console.info(
        `[player] first frame ${width}x${height} mid=RGBA ${pixels[mid]}/${pixels[mid + 1]}/${pixels[mid + 2]}/${pixels[mid + 3]}`,
      );
    }
    // Copy into an alternating staging buffer so FrameStream's internal
    // buffer can be compacted on the next chunk without corrupting pending rAF.
    const slot = this.stagingIdx;
    this.stagingIdx ^= 1;
    let target = this.staging[slot];
    if (!target || target.length !== pixels.length) {
      target = new Uint8Array(pixels.length);
      this.staging[slot] = target;
    }
    target.set(pixels);
    this.latest = { width, height, pixels: target };
    this.scheduleDraw();
  }

  private scheduleDraw(): void {
    if (this.rafId) return;
    this.rafId = requestAnimationFrame(() => {
      this.rafId = 0;
      this.draw();
    });
  }

  private draw(): void {
    const gl = this.gl;
    const frame = this.latest;
    if (!gl || !frame || !this.program || !this.texture) return;
    this.latest = null;

    const viewW = this.displayW > 0 ? this.displayW : frame.width;
    const viewH = this.displayH > 0 ? this.displayH : frame.height;
    if (this.canvas.width !== viewW || this.canvas.height !== viewH) {
      this.canvas.width = viewW;
      this.canvas.height = viewH;
    }

    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.bindTexture(gl.TEXTURE_2D, this.texture);
    if (this.texWidth === frame.width && this.texHeight === frame.height) {
      gl.texSubImage2D(
        gl.TEXTURE_2D,
        0,
        0,
        0,
        frame.width,
        frame.height,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        frame.pixels,
      );
    } else {
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGBA,
        frame.width,
        frame.height,
        0,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        frame.pixels,
      );
      this.texWidth = frame.width;
      this.texHeight = frame.height;
    }
    gl.useProgram(this.program);
    if (this.uTex) gl.uniform1i(this.uTex, 0);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    this.frameDrawn = true;
  }

  get hasFrame(): boolean {
    return this.frameDrawn;
  }

  destroy(): void {
    if (this.rafId) cancelAnimationFrame(this.rafId);
    this.rafId = 0;
    const gl = this.gl;
    if (gl) {
      if (this.texture) gl.deleteTexture(this.texture);
      if (this.program) gl.deleteProgram(this.program);
    }
    this.gl = null;
    this.program = null;
    this.texture = null;
    this.staging = [null, null];
    this.latest = null;
  }
}
