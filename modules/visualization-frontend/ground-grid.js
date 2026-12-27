// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// The second column is the rotated plane normal. Project along listener Y,
// keeping X and Z intact even when the navigation reference pitches.
export function gridHeightAt(rotation, height, x, z) {
  return Math.abs(rotation[4]) > 1e-5
    ? height - (x * rotation[1] + z * rotation[7]) / rotation[4]
    : height;
}

const extent = 3.5;
const points = [[0, 0, 0], [0, 0, 0]];

// Keep the instrument still between observations. Only the inferred heading
// and common flow move the lattice. Fade the perimeter before the near plane.
export function emitGrid(rotation, height, offsetX, offsetZ, opacity, ink, vertex, camera) {
  for (let axis = 0; axis < 2; axis++) {
    for (let i = -7; i <= 7; i++) {
      const lane = i * .5 + (axis ? offsetX : offsetZ);
      let previousAlpha = 0;
      for (let j = 0; j <= 28; j++) {
        const progress = j * .25 - extent;
        const x = axis ? lane : progress, z = axis ? progress : lane;
        const edge = Math.min(1, Math.max(0, 1 - (x * x + z * z) / (extent * extent)));
        const p = points[j % 2];
        p[0] = rotation[0] * x + rotation[2] * z;
        p[1] = height + rotation[3] * x + rotation[5] * z;
        p[2] = rotation[6] * x + rotation[8] * z;
        const near = camera ? p[1] * camera.sx + (p[2] * camera.cy - p[0] * camera.sy) * camera.cx : 0;
        const softness = Math.max(.33, Math.min(1, .78 + near * .21));
        const alpha = opacity * edge * edge * softness;
        if (j && (alpha || previousAlpha)) {
          vertex(points[1 - j % 2], ink[0], ink[1], ink[2], previousAlpha);
          vertex(p, ink[0], ink[1], ink[2], alpha);
        }
        previousAlpha = alpha;
      }
    }
  }
}
