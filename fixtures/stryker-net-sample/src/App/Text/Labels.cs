namespace App.Text;

public static class Labels
{
    public static string Size(int count)
    {
        return count > 1 ? "große" : "kleine";
    }
}
