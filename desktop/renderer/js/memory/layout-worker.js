// The physics beside the window, so that nothing there ever waits for it.
import { physics } from './layout.js';
import { hull } from './brain.js';

let sim = null;
let run = 0;
let timer = null;

function go() {
  timer = null;
  if (!sim) return;
  const until = performance.now() + 12;
  let moved = 0;
  do moved = sim.step(); while (moved && performance.now() < until);
  postMessage({ run, positions: sim.positions.slice(), moving: moved > 0 });
  if (moved) timer = setTimeout(go, 4);
}

onmessage = ({ data }) => {
  if (data.hull) {
    const made = hull();
    postMessage({ hull: made }, Object.values(made).map((v) => v.buffer));
    return;
  }
  if (data.start) {
    run = data.run;
    sim = physics(data.start);
  } else if (!sim || data.run !== run) return;
  else if (data.pin) sim.pin(...data.pin);
  else if (data.free) sim.free();
  if (data.stop) {
    sim = null;
    clearTimeout(timer);
    timer = null;
    return;
  }
  if (data.heat) sim.heat(data.heat);
  if (!timer) timer = setTimeout(go, 0);
};
