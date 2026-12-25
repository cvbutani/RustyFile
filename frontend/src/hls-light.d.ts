// hls.js ships no types for its light build; it shares the full build's API.
declare module 'hls.js/light' {
  export { default } from 'hls.js'
}
