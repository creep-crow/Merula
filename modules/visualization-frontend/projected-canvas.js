// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Minimal Canvas 2D consumer of the same packed vertices as WebGL. The scene
// owns positions, energy, visibility and hit targets in both render paths.
const TAU = Math.PI * 2;

export function drawProjectedBatch(ctx, mode, vertices, count) {
  const halfWidth = ctx.canvas.width / 2, halfHeight = ctx.canvas.height / 2;
  const stride = mode === 'triangles' ? 21 : mode ? 7 : 14;
  let previous = -1;
  for (let i = 0; i + stride <= count * 7; i += stride) {
    const x = (1 + vertices[i]) * halfWidth, y = (1 - vertices[i + 1]) * halfHeight;
    const r = Math.round(vertices[i + 2] * 255);
    const g = Math.round(vertices[i + 3] * 255);
    const b = Math.round(vertices[i + 4] * 255);
    const ink = (r << 16) | (g << 8) | b;
    if (ink !== previous) {
      ctx.strokeStyle = ctx.fillStyle = 'rgb(' + r + ',' + g + ',' + b + ')';
      previous = ink;
    }
    ctx.beginPath();
    if (!mode || mode === 'triangles') {
      ctx.globalAlpha = (vertices[i + 5] + vertices[i + 12]) / 2;
      ctx.moveTo(x, y);
      ctx.lineTo((1 + vertices[i + 7]) * halfWidth, (1 - vertices[i + 8]) * halfHeight);
      if (!mode) ctx.stroke();
      else {
        ctx.lineTo((1 + vertices[i + 14]) * halfWidth, (1 - vertices[i + 15]) * halfHeight);
        ctx.fill();
      }
    } else {
      ctx.globalAlpha = vertices[i + 5];
      const radius = mode === 'spectrum' ? vertices[i + 6] * .14 : Math.min(4, vertices[i + 6] * .17);
      ctx.arc(x, y, radius, 0, TAU);
      ctx.fill();
    }
  }
  ctx.globalAlpha = 1;
}
