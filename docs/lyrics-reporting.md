# Lyrics reports

The desktop client posts the existing JSON without a shared credential. Retire the old value in the worker and release secrets. Keep downstream credentials on the server.

Before rollout, validate report actions, fields and size, rate-limit submissions and deduplicate them in the worker. Reports may be rejected until the worker accepts public clients. Lyrics lookup is independent.
