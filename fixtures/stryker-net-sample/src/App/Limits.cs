namespace App;

public static class Limits
{
    public static bool IsBulk(int count)
    {
        return count >= 10;
    }
}
