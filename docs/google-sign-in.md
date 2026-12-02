# Google sign-in for Gemini

Barry needs a client secret to sign in to Google. The secret is not included with the app. You can use a Gemini API key instead; it does not need this setup.

To use Google sign-in, set `BH_GEMINI_CLIENT_SECRET` to the secret for the client ID in `crates/bh-auth/src/endpoints.rs`. If you use your own Google Cloud OAuth client, change the client ID to match its secret first.

```powershell
[Environment]::SetEnvironmentVariable("BH_GEMINI_CLIENT_SECRET", "<client secret>", "User")
```

Restart Barry after setting the variable. If a saved Google sign-in expires without the secret, Barry cannot refresh it. Barry will use a saved Gemini API key or `GEMINI_API_KEY` if one is available; that may change how requests are billed. Otherwise, set the secret and sign in again, or add an API key in Settings.
