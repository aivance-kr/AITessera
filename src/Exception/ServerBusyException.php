<?php

declare(strict_types=1);

namespace App\Exception;

/**
 * 서버가 일시적으로 요청을 처리할 여력이 없는 경우(예: 비밀번호 해시 동시 실행 한도 초과).
 * 클라이언트는 잠시 후 재시도하면 된다.
 */
final class ServerBusyException extends DomainException
{
    public function __construct(string $message = '요청이 많아 잠시 후 다시 시도해 주세요.')
    {
        parent::__construct($message);
    }

    public function httpStatusCode(): int
    {
        return 503;
    }

    public function errorCode(): string
    {
        return 'SERVER_BUSY';
    }
}
