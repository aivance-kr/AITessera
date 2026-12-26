<?php

declare(strict_types=1);

namespace App\Repository;

use App\Support\ConnectionInterface;

/**
 * 데모 DB 전체 정리. 실행 조건(데모 모드·데모 DB)은 DemoSiteService 가 확인한다.
 */
final readonly class DemoRepository implements DemoRepositoryInterface
{
    /** 자식 → 부모 순서라 FK 를 끄지 않고 지울 수 있다. */
    private const array CHILD_TABLES = ['refresh_tokens', 'email_verifications', 'login_events', 'client_logs'];

    public function __construct(private ConnectionInterface $db)
    {
    }

    public function countUsers(): int
    {
        $stmt = $this->db->pdo()->prepare('SELECT COUNT(*) FROM users');
        $stmt->execute();

        return (int) $stmt->fetchColumn();
    }

    public function deleteAll(): int
    {
        // 테이블 이름은 위 상수에서만 온다.
        foreach (self::CHILD_TABLES as $table) {
            $this->db->pdo()->prepare('DELETE FROM ' . $table)->execute();
        }

        $stmt = $this->db->pdo()->prepare('DELETE FROM users');
        $stmt->execute();

        return $stmt->rowCount();
    }
}
