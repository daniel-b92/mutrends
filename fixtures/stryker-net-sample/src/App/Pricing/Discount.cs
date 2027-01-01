namespace App.Pricing;

public static class Discount
{
    public static int Apply(int price, bool member)
    {
        if (member && price > 100)
        {
            return price - price / 10;
        }
        return price;
    }

    public static int Shipping(int price)
    {
        return price > 50 ? 0 : 5;
    }
}
