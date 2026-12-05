// Captured variables live in heap cells; every cell access is a runtime call.
fn counter(step) {
  let count = 0;
  return fn() {
    count = count + step;
    return count;
  };
}
let tick = counter(3);
tick();
print(tick());
