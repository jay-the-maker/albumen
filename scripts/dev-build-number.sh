#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Print a CFBundleVersion for development and ad hoc builds that is higher than every
# build already uploaded to App Store Connect, so the phone never shows a lower build
# number and a TestFlight update is never treated as a downgrade.
#
#   scripts/dev-build-number.sh
#
# The number is the local time as YYYYMMDDHHMM (for example 202701010245). If the highest
# integer build on App Store Connect is at least that, the number is that build plus one.
# App Store Connect is queried with the API key from the environment or the local config
# file (ALBUMEN_DEV_CONFIG, default $HOME/albumen/dev-install.conf):
#   APP_STORE_CONNECT_API_KEY_PATH, APP_STORE_CONNECT_API_KEY_ID, APP_STORE_CONNECT_API_ISSUER_ID
# If App Store Connect cannot be queried, the timestamp is used and a note goes to stderr.
# ALBUMEN_DEV_BUILD_NUMBER overrides the result (it must still be above App Store Connect
# when that can be checked).
set -euo pipefail

CONFIG_FILE="${ALBUMEN_DEV_CONFIG:-$HOME/albumen/dev-install.conf}"
if [[ -f "$CONFIG_FILE" ]]; then
  # Only fill values that the environment did not set.
  for key in APP_STORE_CONNECT_API_KEY_PATH APP_STORE_CONNECT_API_KEY_ID APP_STORE_CONNECT_API_ISSUER_ID; do
    if [[ -z "${!key:-}" ]]; then
      value="$(sed -n "s/^[[:space:]]*${key}=//p" "$CONFIG_FILE" | tail -1 | sed -e 's/^"//' -e 's/"$//' -e "s/^'//" -e "s/'$//")"
      # The callers source this file, so honor the same expansions for $HOME and ~.
      value="${value//\$\{HOME\}/$HOME}"
      value="${value//\$HOME/$HOME}"
      case "$value" in '~/'*) value="$HOME/${value:2}" ;; esac
      [[ -n "$value" ]] && export "$key=$value"
    fi
  done
fi

STAMP="$(date '+%Y%m%d%H%M')"
WANT="${ALBUMEN_DEV_BUILD_NUMBER:-$STAMP}"
[[ "$WANT" =~ ^[0-9]+$ ]] || { echo "dev-build-number: build number must be digits, got '$WANT'" >&2; exit 2; }

HIGHEST=""
if [[ -n "${APP_STORE_CONNECT_API_KEY_PATH:-}" && -n "${APP_STORE_CONNECT_API_KEY_ID:-}" && -n "${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]] && command -v ruby >/dev/null 2>&1; then
  HIGHEST="$(ruby - <<'RB' 2>/dev/null || true
require 'openssl'; require 'base64'; require 'json'; require 'net/http'; require 'uri'
begin
  kid = ENV['APP_STORE_CONNECT_API_KEY_ID']; iss = ENV['APP_STORE_CONNECT_API_ISSUER_ID']
  path = ENV['APP_STORE_CONNECT_API_KEY_PATH'].sub(%r{\A~/}, ENV['HOME'] + '/')
  key = OpenSSL::PKey.read(File.read(path))
  b64 = ->(s) { Base64.urlsafe_encode64(s).delete('=') }
  now = Time.now.to_i
  input = b64.({ alg: 'ES256', kid: kid, typ: 'JWT' }.to_json) + '.' + b64.({ iss: iss, iat: now, exp: now + 300, aud: 'appstoreconnect-v1' }.to_json)
  seq = OpenSSL::ASN1.decode(key.sign('SHA256', input))
  tok = input + '.' + b64.(seq.value.map { |i| i.value.to_s(2).rjust(32, "\x00") }.join)
  get = lambda do |p|
    u = URI('https://api.appstoreconnect.apple.com' + p)
    req = Net::HTTP::Get.new(u); req['Authorization'] = "Bearer #{tok}"
    res = Net::HTTP.start(u.host, 443, use_ssl: true, open_timeout: 10, read_timeout: 20) { |h| h.request(req) }
    raise "HTTP #{res.code}" unless res.code == '200'
    JSON.parse(res.body)
  end
  best = 0
  get.('/v1/apps?fields[apps]=bundleId&limit=200')['data'].each do |app|
    next unless app.dig('attributes', 'bundleId').to_s.start_with?(ENV['ALBUMEN_BUNDLE_PREFIX'] || 'photos.albumen.browse')
    url = "/v1/builds?filter[app]=#{app['id']}&limit=200&fields[builds]=version"
    while url
      doc = get.(url)
      doc['data'].each do |b|
        v = b.dig('attributes', 'version').to_s.split('.').first.to_s
        best = v.to_i if v =~ /\A\d+\z/ && v.to_i > best
      end
      nxt = doc.dig('links', 'next')
      url = nxt && nxt.sub('https://api.appstoreconnect.apple.com', '')
    end
  end
  puts best
rescue StandardError
  exit 1
end
RB
)"
fi

if [[ ! "$HIGHEST" =~ ^[0-9]+$ && "${ALBUMEN_REQUIRE_STORE_QUERY:-0}" == "1" && -n "${APP_STORE_CONNECT_API_KEY_PATH:-}${APP_STORE_CONNECT_API_KEY_ID:-}${APP_STORE_CONNECT_API_ISSUER_ID:-}" ]]; then
  echo "dev-build-number: could not read the latest App Store Connect build; nothing was published." >&2
  exit 1
fi

# An upload can take time to appear in App Store Connect. Include the build
# number reserved by the latest TestFlight publishing run on this Mac.
LOCAL_RECORD="${ALBUMEN_RUNS:-$HOME/albumen/runs}/testflight-last-build"
if [[ -e "$LOCAL_RECORD" ]]; then
  LOCAL_BUILD="$(tr -d '[:space:]' < "$LOCAL_RECORD")"
  [[ "$LOCAL_BUILD" =~ ^[0-9]+$ ]] || { echo "dev-build-number: invalid build number in $LOCAL_RECORD" >&2; exit 1; }
  if [[ ! "$HIGHEST" =~ ^[0-9]+$ ]] || (( LOCAL_BUILD > HIGHEST )); then
    HIGHEST="$LOCAL_BUILD"
  fi
fi

if [[ "$HIGHEST" =~ ^[0-9]+$ ]]; then
  if (( WANT <= HIGHEST )); then
    if [[ -n "${ALBUMEN_DEV_BUILD_NUMBER:-}" ]]; then
      echo "dev-build-number: ALBUMEN_DEV_BUILD_NUMBER=$WANT is not above App Store Connect build $HIGHEST." >&2
      exit 2
    fi
    WANT=$(( HIGHEST + 1 ))
  fi
  echo "dev-build-number: $WANT (highest App Store Connect build $HIGHEST)" >&2
else
  echo "dev-build-number: $WANT (App Store Connect not queried; using the timestamp)" >&2
fi
echo "$WANT"
