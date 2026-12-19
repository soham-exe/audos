# Lyrics reporting rollout

The desktop app is a public client. It sends the existing JSON reports over
HTTPS with no shared credential. The user agent is informational.

Before deploying the client, update the reporting worker to accept public
submissions safely. Enforce request size and field limits, validate the
action and schema, rate-limit submissions and deduplicate reports. Treat
reports as untrusted input for moderation. Keep any downstream credentials
only on the server. If identity is required, use an interactive user login
and short-lived scoped tokens before enabling authenticated submissions.

Retire the previous shared value on the worker and remove it from release
secrets. Older installations must be treated as public clients too.
The worker is maintained separately. Until it accepts these requests,
reports may fail with an authorization error and remain available to retry.
Lyrics lookup and verification are independent of reporting.
