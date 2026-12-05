// Recursive Fibonacci: integer guards, a fused compare-and-branch,
// and calls that go back through the runtime.
fn fib(n) {
  if n < 2 { return n; }
  return fib(n - 1) + fib(n - 2);
}
print(fib(20));
