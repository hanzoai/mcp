# Source this in a CI step that runs cargo. hanzoai/rsi is private: git reads it with the job's own
# token, which the checkout left in this repository's configuration. Without one, nothing changes.
header=$(git config --local --get http.https://factory.hanzo.ai/.extraheader || true)
if [ -n "$header" ]; then
  export GIT_CONFIG_COUNT=1
  export GIT_CONFIG_KEY_0=http.https://git.hanzo.ai/.extraheader
  export GIT_CONFIG_VALUE_0="$header"
fi
unset header
