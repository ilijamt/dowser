import decky


class Plugin:
    async def _main(self):
        decky.logger.info("dowser loaded")

    async def _unload(self):
        decky.logger.info("dowser unloaded")
