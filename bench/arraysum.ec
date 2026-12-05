fn fill(n) { let a = []; for i in 0..n { push(a, i * 3 % 101); } return a; }
fn sum(a) { let t = 0; let n = len(a); let i = 0; while i < n { t = t + a[i]; i = i + 1; } return t; }
let a = fill(100000);
let total = 0;
for k in 0..60 { total = total + sum(a); }
print(total);
