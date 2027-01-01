using App;
using App.Pricing;
using App.Text;

namespace App.Tests;

public class AppTests
{
    [Fact]
    public void Discounts()
    {
        Assert.Equal(180, Discount.Apply(200, true));
        Assert.Equal(200, Discount.Apply(200, false));
    }

    [Fact]
    public void Ships()
    {
        Assert.Equal(0, Discount.Shipping(80));
        Assert.Equal(5, Discount.Shipping(20));
    }

    [Fact]
    public void Bulk()
    {
        Assert.True(Limits.IsBulk(20));
    }

    [Fact]
    public void Sizes()
    {
        Assert.Equal("große", Labels.Size(2));
    }
}
