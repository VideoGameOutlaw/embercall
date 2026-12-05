// A tour of the language. The last line overflows the 62-bit integer range
// on purpose, so the program ends with a runtime error.
fn fib(n) { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }
print(fib(20));
let a = [1, 2, 3];
push(a, 4);
let s = 0;
for i in 0..len(a) { s = s + a[i]; }
print(s, a, "str" + "ing", 1.5 * 2);
fn counter() { let c = 0; return fn() { c = c + 1; return c; }; }
let k = counter();
k(); k();
print(k());
print(2305843009213693951 + 0);
print(2305843009213693951 + 1);
