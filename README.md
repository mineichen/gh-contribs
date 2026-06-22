# Generate statistics for github contributions

## Usage 
### Generate a token
https://github.com/settings/tokens

No Private repos: AccessToken Classic -> repo:status

With private: AccessToken

### Example calls
GITHUB_TOKEN=ghp_FOOBARTOKEN cargo run -- mineichen
GITHUB_TOKEN=ghp_FOOBARTOKEN cargo run -- mineichen --stats
