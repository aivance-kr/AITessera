<?php

declare(strict_types=1);

namespace App\Repository;

/**
 * 데모 사이트 데이터 정리 계약 — 닫힌 테스트 사이트를 잠깐 여는 컨테이너에서만 쓴다.
 */
interface DemoRepositoryInterface
{
    public function countUsers(): int;

    /**
     * 탈퇴(소프트 삭제)한 행까지 모든 회원과 토큰·로그인 기록·수집 로그를 지운다.
     *
     * @return int 지운 회원 수
     */
    public function deleteAll(): int;
}
