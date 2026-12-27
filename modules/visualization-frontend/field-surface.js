// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import {staticBedDirection} from './visual-space.js';

// A projected density of measured source envelopes, not a model of room SPL.
// The compact kernel has zero slope at its edge. Reuse one small height field
// so work per fragment is independent of source count and device pixel ratio.
const cols = 112, rows = 64;
export class ProjectedField {
  values = new Float32Array(cols * rows);
  point = [0, 0, 0];

  sample(project, objects, channels, positionAt, now) {
    this.values.fill(0);
    if (!objects) return false;
    let active = false;
    // A front-facing layer retains height separation. When viewed from
    // overhead the same footprint opens out onto the horizontal plane.
    const shear = project.sx * project.sy * project.cy * project.cx * rows / (cols * project.invAspect);
    const spread = .11 + .23 * Math.abs(project.sx) + .45 * project.sx ** 8;
    for (const value of objects.values()) {
      const {object, visualEnergy} = value;
      const {meter} = object;
      if (meter.silent || !meter.sampleCount || !Number.isFinite(meter.rmsDbfs)
          || meter.rmsDbfs <= -60 || !(visualEnergy > 0)) continue;
      const p = object.kind === 'static' ? staticBedDirection(object.staticType, channels)
        : object.spatial.positionValid ? positionAt(value, now) : null;
      if (!p) continue;
      project.into(p, this.point);
      const x = this.point[0], y = this.point[1], depth = this.point[2];
      if (depth <= -3.4) continue; // Same near plane as the marker projection.
      const scale = Math.min(1.6, 3.9 / (3.9 + depth)) * project.scale;
      const rx = Math.max(2, cols * scale * project.invAspect * 1.37);
      const ry = Math.max(2, rows * scale * spread);
      const cx = (x + 1) * cols * .5 - .5, cy = (y + 1) * rows * .5 - .5;
      const lo = Math.max(0, Math.ceil(cx - rx)), hi = Math.min(cols - 1, Math.floor(cx + rx));
      for (let i = lo; i <= hi; i++) {
        const dx = (i - cx) / rx;
        const k = 1 - dx * dx;
        const center = cy + shear * (i - cx);
        const radius = Math.sqrt(k) * ry;
        const top = Math.min(rows - 1, Math.floor(center + radius));
        const bottom = Math.max(0, Math.ceil(center - radius));
        if (top < bottom) continue;
        active = true;
        for (let j = bottom; j <= top; j++) {
          const dy = (j - center) / ry;
          const f = k - dy * dy;
          const square = f * f * visualEnergy;
          this.values[j * cols + i] += square * square;
        }
      }
    }
    return active;
  }
}

const vertex = `#version 300 es
out vec2 uv;
void main() {
  uv = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
  gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}`;

const fragment = `#version 300 es
precision highp float;
in vec2 uv;
uniform highp sampler2D density;
uniform vec4 view;
uniform vec3 plate;
// Cubic B-spline reconstruction, using four hardware-linear samples to
// remove the polygonal kinks bilinear height fields produce at isolines.
float sampleDensity(vec2 p) {
  vec2 n = vec2(textureSize(density,0));
  vec2 pixel = p * n - .5, base = floor(pixel), t = pixel - base;
  vec2 t2 = t*t, t3 = t*t2, tInv = 1.0 - t;
  vec2 w0 = tInv*tInv*tInv/6.0, w1 = (4.0 - 6.0*t2 + 3.0*t3)/6.0;
  vec2 w3 = t3/6.0, g0 = w0+w1, g1 = 1.0-g0;
  vec2 low = (base - .5 + w1/g0)/n, high = (base + 1.5 + w3/g1)/n;
  return mix(mix(texture(density,low).r,texture(density,vec2(high.x,low.y)).r,g1.x),
             mix(texture(density,vec2(low.x,high.y)).r,texture(density,high).r,g1.x),g1.y);
}
out vec4 outColor;
void main() {
  vec2 q = (uv * 2.0 - 1.0) * vec2(view.x, 1.0);
  q.y -= plate.y;
  float depth = 1.0 - smoothstep(0.0, 1.5, length(q * vec2(.72, 1.03)));
  float room = depth * (0.029 + 0.012 * q.y);
  // Silence and the dedicated spectrum view never sample an old source field.
  if (view.w == 0.0) {
    outColor = vec4(vec3(view.y + view.z * room), 1.0);
    return;
  }
  float energy = sampleDensity(uv);
  float exposure = log2(1.0 + energy);
  float mist = 1.0 - exp2(-.63 * exposure);
  // Use derivatives for subpixel antialiasing and suppress detail above
  // the display resolution. Level sets have no phase clock or idle motion.
  float phase = exposure * 10.0;
  float spacing = fwidth(phase) * plate.z;
  float dist = abs(fract(phase + .5) - .5);
  float line = (1.0 - smoothstep(.0, max(.001, spacing), dist))
    * smoothstep(.015, .05, spacing) * (1.0 - smoothstep(.27, .46, spacing));
  float edge = smoothstep(.4, 1.35, length(q) / max(.15, plate.x));
  float layering = smoothstep(.01, .65, depth);
  float tone = room + view.w * layering * (.146 * mist * (.65 + .35 * edge)
    + .044 * line * (.08 + .92 * edge));
  outColor = vec4(vec3(view.y + view.z * tone), 1.0);
}`;

export function createFieldSurface(gl, shader, mainProgram) {
  if (!gl.texStorage2D) return null;
  const program = gl.createProgram();
  gl.attachShader(program, shader(gl.VERTEX_SHADER, vertex));
  gl.attachShader(program, shader(gl.FRAGMENT_SHADER, fragment));
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
  const view = gl.getUniformLocation(program, 'view');
  const plate = gl.getUniformLocation(program, 'plate');
  const field = new ProjectedField();
  const texture = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_2D, texture);
  gl.texStorage2D(gl.TEXTURE_2D, 1, gl.R16F, cols, rows);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  return function draw(project, ground, objects, channels, positionAt, now, opacity) {
    const active = field.sample(project, objects, channels, positionAt, now);
    gl.useProgram(program);
    const lineWidth = Math.min(1.55, Math.max(1, gl.drawingBufferHeight / 870));
    gl.uniform3f(plate, project.scale, project.offsetY, lineWidth);
    gl.uniform4f(view, 1 / project.invAspect, ground, ground < .5 ? 1 : -.72, active ? opacity : 0);
    if (active) {
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, cols, rows, gl.RED, gl.FLOAT, field.values);
    }
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    gl.useProgram(mainProgram);
  };
}
