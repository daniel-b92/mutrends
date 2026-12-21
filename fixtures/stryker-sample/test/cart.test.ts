import { expect, test } from "vitest";
import { Cart, shippingCost } from "../src/cart";

test("a new cart is empty", () => {
  expect(new Cart().isEmpty()).toBe(true);
});

test("adding an item fills the cart", () => {
  const cart = new Cart();
  cart.add({ name: "shirt", price: 20, quantity: 1 });
  expect(cart.isEmpty()).toBe(false);
});

test("large orders ship for free", () => {
  expect(shippingCost(80)).toBe(0);
});
