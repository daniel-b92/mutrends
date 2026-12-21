export interface Item {
  name: string;
  price: number;
  quantity: number;
}

export class Cart {
  private items: Item[] = [];

  add(item: Item): void {
    if (item.quantity <= 0) {
      return;
    }
    this.items.push(item);
  }

  isEmpty(): boolean {
    return this.items.length === 0;
  }

  names(): string[] {
    return this.items.map((item) => item.name);
  }
}

export function shippingCost(total: number): number {
  return total >= 50 ? 0 : 5;
}

export function describe(cart: Cart): string {
  return cart.isEmpty() ? "empty" : cart.names().join(", ");
}
