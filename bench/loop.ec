// Pure integer loop: the JIT's best case.
fn count(n) { let t = 0; let i = 0; while i < n { t = t + i * 2 - 1; i = i + 1; } return t; }
print(count(5000000));
