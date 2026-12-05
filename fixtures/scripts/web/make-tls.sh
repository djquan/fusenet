#!/bin/sh
# Regenerates fixtures/web/tls: a test CA, a server certificate for localhost, fusenet.test, 127.0.0.1
# and ::1, that certificate's key in two encodings, the full chain, and an unrelated key.
# Usage: sh fixtures/scripts/web/make-tls.sh <repo root>
# The validity window starts in 2024 so a CI clock that is behind the machine that generated the
# files still accepts them.
set -eu

root=$1
out=$root/fixtures/web/tls
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

start=20240101000000Z
end=21240101000000Z

: > "$work/index.txt"
echo 01 > "$work/serial"

cat > "$work/openssl.cnf" <<CNF
[ca]
default_ca = ca_default
[ca_default]
dir = $work
database = \$dir/index.txt
serial = \$dir/serial
new_certs_dir = \$dir
default_md = sha256
policy = policy_any
unique_subject = no
[policy_any]
commonName = supplied
[req]
distinguished_name = dn
prompt = no
[dn]
CN = fusenet web test CA
[v3_ca]
basicConstraints = critical,CA:TRUE,pathlen:0
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
[v3_leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost,DNS:fusenet.test,IP:127.0.0.1,IP:::1
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid
CNF

openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out "$work/ca.key"
openssl req -new -key "$work/ca.key" -config "$work/openssl.cnf" -out "$work/ca.csr"
openssl ca -batch -config "$work/openssl.cnf" -selfsign -keyfile "$work/ca.key" \
    -in "$work/ca.csr" -extensions v3_ca -startdate "$start" -enddate "$end" \
    -notext -out "$out/ca.pem"

openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out "$out/server.key"
openssl req -new -key "$out/server.key" -subj /CN=localhost -out "$work/server.csr"
openssl ca -batch -config "$work/openssl.cnf" -cert "$out/ca.pem" -keyfile "$work/ca.key" \
    -in "$work/server.csr" -extensions v3_leaf -startdate "$start" -enddate "$end" \
    -notext -out "$out/server.pem"

openssl ec -in "$out/server.key" -out "$out/server-sec1.key" 2> /dev/null
cat "$out/server.pem" "$out/ca.pem" > "$out/fullchain.pem"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -out "$out/other.key"

openssl x509 -in "$out/ca.pem" -noout -subject -dates
openssl x509 -in "$out/server.pem" -noout -subject -dates -ext subjectAltName
openssl verify -CAfile "$out/ca.pem" "$out/server.pem"
chmod 644 "$out"/*
