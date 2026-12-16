#!/bin/sh
# Installed only on the private fixture PATH; no daemon or network access.
set -eu
cd "${SERVE_FIXTURE:?}"
echo "$*" >> calls
echo 'private CLI diagnostic' >&2
case "$*" in
  'status --json --peers=false')
    case ${FAILURE:-} in
      offline) echo '{"BackendState":"Stopped"}'; exit;;
      denied) exit 1;;
      invalid) echo 'not json'; exit;;
      name) name='bad@proxy.fixture.ts.net';;
      *) name='phone.fixture.ts.net';;
    esac
    echo "{\"BackendState\":\"Running\",\"Self\":{\"Online\":true,\"DNSName\":\"$name.\"},\"CurrentTailnet\":{\"MagicDNSEnabled\":true},\"CertDomains\":[\"$name\"]}"
    ;;
  'serve status --json')
    case ${FAILURE:-} in
      conflict) echo '{"TCP":{"8444":{"HTTPS":true}}}'; exit;;
      funnel) echo '{"AllowFunnel":{"phone.fixture.ts.net:8444":true}}'; exit;;
      foreground) echo '{"Foreground":{"other":{"TCP":{"8444":{"HTTP":true}}}}}'; exit;;
      unknown) echo '{"Unsupported":true}'; exit;;
    esac
    if [ ! -f target ]; then echo '{"TCP":{"443":{"HTTPS":true}}}'; exit; fi
    read -r target < target
    case ${FAILURE:-} in
      wrong) target=http://127.0.0.1:1;;
      public) echo '{"Foreground":{"ours":{"AllowFunnel":{"phone.fixture.ts.net:8444":true}}}}'; exit;;
    esac
    echo '{"TCP":{"443":{"HTTPS":true}},"Foreground":{"ours":{"TCP":{"8444":{"HTTPS":true}},"Web":{"phone.fixture.ts.net:8444":{"Handlers":{"/":{"Proxy":"'"$target"'"}}}}}}}'
    ;;
  'serve --https=8444 http://127.0.0.1:'*)
    if [ "${FAILURE:-}" = permission ]; then exit 1; fi
    echo $$ > pid
    echo "$3" > pending
    /bin/mv pending target
    exec /bin/sleep 90
    ;;
  *) exit 1;;
esac
