'use strict'
// Runs after the bootstrap has captured stdout, like asynchronous dependency logging.
setImmediate(() => {
  console.log('dependency console log')
  console.info('dependency console info')
  process.stdout.write('dependency direct stdout\n')
})
