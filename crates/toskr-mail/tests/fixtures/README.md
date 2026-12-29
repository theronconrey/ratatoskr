# Test fixtures

`test-only-dkim-key.pem` and `test-only-dkim-key-pkcs1.pem` are RSA private
keys made for the tests of DKIM signing, in the two forms `openssl` writes.
They sign nothing outside the tests and no domain publishes them. Do not use
them for a server.
