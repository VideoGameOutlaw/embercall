fn build(n) { let s = ""; for i in 0..n { s = s + str(i % 10); } return s; }
let total = 0;
for k in 0..150 { total = total + len(build(2000)); }
print(total);
