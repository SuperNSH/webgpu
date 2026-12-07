import dragonRawData from "./stanfordDragonData";
import { computeSurfaceNormals } from "./utils";

const raw = dragonRawData.positions as [number, number, number][];
const min = [0, 1, 2].map((i) => Math.min(...raw.map((p) => p[i])));
const max = [0, 1, 2].map((i) => Math.max(...raw.map((p) => p[i])));
const center = [0, 1, 2].map((i) => (min[i] + max[i]) / 2);
const scale = 40 / Math.max(...[0, 1, 2].map((i) => max[i] - min[i]));

export const mesh = {
  positions: raw.map((p) => p.map((v, i) => (v - center[i]) * scale) as [number, number, number]),
  triangles: dragonRawData.cells as [number, number, number][],
  normals: [] as [number, number, number][],
};

mesh.normals = computeSurfaceNormals(mesh.positions, mesh.triangles);
