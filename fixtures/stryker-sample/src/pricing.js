export function subtotal(items) {
  let sum = 0;
  for (const item of items) {
    sum += item.price * item.quantity;
  }
  return sum;
}

export const applyDiscount = (total, percent) => {
  if (percent < 0 || percent > 100) {
    throw new RangeError("percent out of range");
  }
  return total - (total * percent) / 100;
};

// The two `value > 0` checks give identical mutants within one function.
export function countPositive(first, second) {
  let count = 0;
  let value = first;
  if (value > 0) {
    count += 1;
  }
  value = second;
  if (value > 0) {
    count += 1;
  }
  return count;
}

// Non-ASCII text before a mutant on the same line, to check column units.
export function sizeLabel(size) {
  const label = "Größe 👕: " + (size > 40 ? "groß" : "klein");
  return label;
}
