import { expect, test } from "vitest";
import { applyDiscount, countPositive, sizeLabel, subtotal } from "../src/pricing.js";

// Shared assertion. changes.patch weakens it without touching any test body.
function expectCount(first, second, expected) {
  expect(countPositive(first, second)).toBe(expected);
}

test("subtotal sums price times quantity", () => {
  expect(subtotal([{ price: 3, quantity: 2 }])).toBe(6);
});

test("applyDiscount reduces the total", () => {
  expect(applyDiscount(200, 10)).toBe(180);
});

test("applyDiscount rejects an invalid percentage", () => {
  expect(() => applyDiscount(200, 101)).toThrow(RangeError);
});

test("countPositive counts positive values", () => {
  expectCount(1, 1, 2);
  expectCount(-1, -1, 0);
});

// Deliberately weak: it leaves survivors behind.
test("sizeLabel mentions the size", () => {
  expect(sizeLabel(42)).toContain("groß");
});
