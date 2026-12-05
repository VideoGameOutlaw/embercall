// A counted loop: the loop header is an on-stack entry point and the
// constant step folds into the add.
fn sum_to(n) {
  let total = 0;
  for i in 0..n {
    total = total + i * 2;
  }
  return total;
}
print(sum_to(1000));
