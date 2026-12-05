// The float call leaves feedback at the add, so the JIT compiles that site
// as a generic runtime call while the compare keeps its integer guard.
fn scale(x, limit) {
  let y = x + 1;
  if y < limit { return y; }
  return limit;
}
print(scale(2, 10));
print(scale(2.5, 10));
