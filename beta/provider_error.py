"""Common failure codes used by the provider bridges and result receipts."""

FAILURE_CODES = {
    400: "PROVIDER_REQUEST_REJECTED",
    401: "PROVIDER_AUTH_REQUIRED",
    403: "PROVIDER_ACCESS_DENIED",
    429: "PROVIDER_RATE_LIMIT",
    503: "PROVIDER_UNAVAILABLE",
    504: "PROVIDER_TIMEOUT",
}


class ProviderError(ValueError):
    def __init__(self, status, message, code=None):
        super().__init__(message)
        self.status = status
        self.code = code or FAILURE_CODES.get(status, "PROVIDER_REQUEST_FAILED")
