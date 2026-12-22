#!/bin/bash
# The login of the real program. Usage: bash tests/login_smoke.sh <program>
cd "$(dirname "$0")/.." || exit 1
D=$(mktemp -d); U=http://127.0.0.1:18080; J=$D/jar; bad=0
export HF_PASSWORD='Prüf "Wort" 1' HF_DATA_DIR=$D HF_PORT=18080 HF_BIND=0.0.0.0 HF_NO_BROWSER=1 HF_MODELS_DIR=$PWD/models
good='{"password":"Prüf \"Wort\" 1"}'; json='Content-Type: application/json'
"$1" >"$D/log" 2>&1 & P=$!
for _ in $(seq 40); do curl -s $U/healthz >/dev/null && break; sleep .25; done
c() { curl -s -o "$D/body" -w '%{http_code} %{redirect_url}' "$@"; }
t() { if [ "$2" == "$3" ]; then echo "ok   $1"; else echo "FAIL $1: $2 instead of $3"; bad=1; fi; }
has() { if grep -q "$2" "$3"; then echo "ok   $1"; else echo "FAIL $1"; bad=1; fi; }

for path in /login /login.js /style.css /icon.png; do t "$path is open" "$(c $U$path)" "200 "; done
c $U/login >/dev/null; has "login page asks for the password" 'type="password"' "$D/body"
t "page leads to the login" "$(c $U/)" "303 $U/login"
for path in /api/state /api/history /api/jobs /api/folders /app.js /lang.js; do t "$path is locked" "$(c $U$path)" "401 "; done
t "download link leads to the login" "$(c -H 'Accept: text/html' $U/api/tasks/x/export)" "303 $U/login"
for path in //api/state /api/login/../state /login/../api/state /%61pi/state /API/state; do
  r=$(c --path-as-is "$U$path"); case $r in 401*) echo "ok   $path is locked" ;; *) echo "FAIL $path: $r"; bad=1 ;; esac
done
if curl -sI $U/api/state | grep -qi www-authenticate; then echo "FAIL the browser would ask for a password"; bad=1; fi
t "other web site refused" "$(c -H 'Origin: http://evil.example' -H "$json" -d "$good" $U/api/login)" "403 "
t "wrong password" "$(c -H "$json" -d '{"password":"x"}' $U/api/login)" "401 "
t "right password" "$(c -c "$J" -D "$D/head" -H "$json" -d "$good" $U/api/login)" "204 "
has "cookie is hidden from scripts" 'HttpOnly' "$D/head"
t "logged in: state" "$(c -b "$J" $U/api/state)" "200 "
t "logged in: page" "$(c -b "$J" $U/)" "200 "; has "page offers to log out" '"login":true' "$D/body"
t "logged in: /login leads to the page" "$(c -b "$J" $U/login)" "303 $U/"
t "script with Basic" "$(c -u "admin:$HF_PASSWORD" $U/api/state)" "200 "
t "browser with remembered Basic sees the login" "$(c -H "Authorization: Basic $(printf %s "admin:$HF_PASSWORD" | base64 -w0)" $U/)" "303 $U/login"
cp "$J" "$J.old"; t "log out" "$(c -b "$J" -c "$J" -X POST $U/api/logout)" "204 "
t "old cookie is worthless" "$(c -b "$J.old" $U/api/state)" "401 "
curl -s -D "$D/head" -o /dev/null -H 'X-Forwarded-Proto: https' -H "$json" -d "$good" $U/api/login; has "cookie is Secure behind HTTPS" '; Secure' "$D/head"
for _ in 1 2 3 4 5 6 7 8; do c -u admin:old $U/api/state >/dev/null; done
t "one old password again and again does not lock" "$(c -H "$json" -d "$good" $U/api/login)" "204 "
for i in 1 2 3 4 5; do c -H "$json" -d "{\"password\":\"x$i\"}" $U/api/login >/dev/null; done
t "guessing locks" "$(c -H "$json" -d "$good" $U/api/login)" "429 "
kill $P; wait $P 2>/dev/null; rm -rf "$D"; exit $bad
