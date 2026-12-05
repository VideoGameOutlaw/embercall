fn make_adder(k) { return fn(x) { return x + k; }; }
fn compose(f, g) { return fn(x) { return g(f(x)); }; }
let inc = make_adder(1);
let add3 = make_adder(3);
let both = compose(inc, add3);
let t = 0;
for i in 0..1000000 { t = both(t) - 3; }
print(t);
