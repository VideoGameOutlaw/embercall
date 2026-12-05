// Two bodies orbiting under an inverse-square force, boxed floats throughout.
fn simulate(steps) {
  let x = 1.0; let y = 0.0; let vx = 0.0; let vy = 1.0; let dt = 0.001;
  for i in 0..steps {
    let r2 = x * x + y * y;
    let r = sqrt(r2);
    let f = 1.0 / (r2 * r);
    vx = vx - x * f * dt;
    vy = vy - y * f * dt;
    x = x + vx * dt;
    y = y + vy * dt;
  }
  return int(x * 1000000.0);
}
print(simulate(1000000));
