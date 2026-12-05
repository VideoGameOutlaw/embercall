// Constant folding removes the arithmetic and its guards entirely;
// the unused load of the parameter is dead code.
fn answer(unused) {
  let a = 6;
  let b = 7;
  let ignored = unused;
  return a * b;
}
print(answer(0));
